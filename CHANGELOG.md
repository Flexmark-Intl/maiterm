# Changelog

## v3.28.2

Many agents on one server over SSH stay connected to maiTerm, and after a dropped connection maiTerm ends a tab's old agent on the server before it resumes the tab.

### SSH

- **No second agent after a dropped connection.** The old agent could keep running on the server for minutes while maiTerm resumed another beside it. maiTerm now looks for a tab's old agent and ends it before it resumes the tab, without asking you anything. This works on Linux servers that let maiTerm in without a password prompt. An agent in `tmux`, `screen` or `zellij` is left running.
- **Many agents on one server keep their maiTerm tools.** Each remote Claude held a connection for every MCP server maiTerm shares with it. With enough agents on one server, macOS's ssh hit its limit and cut them all off from maiTerm, again and again. Each one now holds about two.
- **A connection that keeps failing is given more time** between attempts, and Claude's MCP servers are reconnected at a calmer pace instead of flooding the session with reconnect commands.

### Agent bridges

- **A closed bridge stays closed.** A message already on its way to another window could still be delivered after the bridge closed, and bring the bridge back.
- **A bridge no longer looks closed while one of its tabs is moving to another window.** In a mesh, a reply sent at that moment went to the mesh instead.
- A card whose command is for an agent in another window now says why it has no **Run**, and shows that tab's name.

### Fixes

- After you switch Claude accounts, agents resumed under the new account can save to their memory again without waiting for your approval.

## v3.28.1

Agent bridges now reach agents in your other windows, and on a Mac, terminals no longer lose access to your local network after maiTerm updates itself.

### Agent bridges

- **Bridge to an agent in another window.** The Agent Bridge picker lists this window's agents first, then each other window's under its name. You can connect to one or fork it, and an agent can ask for the same. Hover the ⇄ on a tab to see which window its partner is in.
- **Moving a tab to another window keeps its bridge.** Before, the move closed it.
- **A message that can't be delivered to another window is withdrawn**, and the agent that sent it is told, so it never arrives late.
- **Archiving a tab closes its bridge**, like closing the tab does, and its partner is told. Restoring the tab doesn't bring the bridge back.

### Fixes

- **macOS: terminals keep access to your local network after an update.** After updating from inside the app, devices on your network could answer "No route to host" until you quit and reopened maiTerm. The restart into this version is still done by the version you have now, so if you see that error after this update, quit and reopen maiTerm once. Later updates restart the new way.
- maiLink no longer shows an agent's finished helpers as running again.

## v3.28.0

Agents that are working when maiTerm quits or updates pick up where they left off, tabs come back in the background instead of behind a window, and approval cards wait for you as long as it takes, even across a restart.

### Restarts

- **Working agents carry on after a restart.** With the Overlord and follow-ups on, an agent that was in the middle of something when maiTerm quit or updated is told to continue once its session is back. The sidebar shows how many are resuming, with a **Stop**. Two settings beside the follow-up settings turn this off or make **Quit** ask first. It starts with the first restart after this update.
- **Tabs are restored in the background.** You can use maiTerm right away while a progress line at the bottom of the sidebar counts tabs in. The workspace on screen comes first, and opening a tab that is still waiting starts it at once.

### Approvals

- **Requests from agents no longer expire.** A card waits until you answer it, survives a restart of maiTerm, and is checked again when you approve it.
- **An agent can ask to replace a bridge.** The card names each bridge that would close, and approving it swaps them. An agent can close its own bridge without asking.
- **Hive cards say more of what approving them does**: every command added, removed or changed, which check a merge must pass, and whether maiTerm pushes. If the check or the push setting changes while a card waits, you are asked again.
- **A bare "blocked" report from an agent goes to the Overlord agent** instead of putting a card in front of you. Questions and decisions an agent asks you still do.
- **A card that has just moved or appeared ignores a stray click**, so you don't approve something you haven't read.

### Browser link

- **Agents can close Chrome tabs.** Tabs an agent opened itself close at once. Any other tab, or one with unsaved changes, goes on a card for you to approve.
- **An agent's new tabs open beside its other linked tabs**, in one group per window.
- **A 1Password popup no longer locks the agent out of a page**, and typing works in fields that turn each entry into a chip.
- Closing tabs needs the maiTerm Chrome extension 0.10.0 or later, and the 1Password fix needs 0.11.0. Chrome updates the extension by itself.

### Agents

- **Claude gets its MCP servers back after a dropped connection.** When an SSH connection was down long enough for Claude to give up on its servers, maiTerm now reconnects them for you.
- **Antigravity says why an MCP server isn't available in a tab**, and no longer keeps an idle helper running for it.

### maiLink

- **Faster while your phone is connected**: chats open sooner, the chat list loads faster, and macOS no longer slows maiTerm down while you are away from the Mac.
- **Tasks from a tab's own workspace come first** in its list.
- **Background commands are matched to the right process**, so Stop ends the one you chose and a running one no longer shows as ended.

### Fixes

- Closing or moving a tab no longer wakes the suspended tab next to it.
- Swiping sideways on the tab bar scrolls smoothly, and reloading a tab keeps the bar where it was.
- **Run** on a card works in a Claude session that has a name, and when the input box is dimmed.
- Two agents posting files to Mattermost at the same time no longer lose each other's attachments.
- A tab not ready for its mesh shows the mesh icon in red.

## v3.27.0

Agents can find the page you already have open in Chrome and ask to use it, and can attach files to a page for you. Browser links now survive a Chrome restart, closing Chrome's debugging bar pauses agents instead of cutting them off, and SSH agents stay connected to maiLink after maiTerm restarts.

### Browser link

- **Agents can find your open tabs.** An agent can search the tabs you have open in Chrome (never incognito windows) and ask to link the ones it needs, or a new tab at a site, on one card. Nothing is linked until you approve it. Two switches in the extension's popup turn searching or asking off.
- **Agents can attach files to a page**, through its file field, upload button or drop zone. Files in the agent's project go straight in. Anything else is shown to you first on one card listing each file, its size and the site, and you can allow a whole folder for that site. After a failure the agent is told which files went in, so nothing is attached twice.
- **Links survive a browser restart and an extension update.** After Chrome restarts, each link finds the tab Chrome restored at the same address. Any it can't match are offered back in the popup.
- **Closing Chrome's debugging bar pauses agents** until you press Resume in the popup, instead of dropping every link. **Disconnect all** still ends every link.
- **Bring a linked tab to the front.** Popup switches can bring a tab forward when you link it, or whenever an agent clicks, types or navigates in it.
- Requires the maiTerm Chrome extension 0.8.0.

### Agents

- **SSH agents reconnect to maiLink after a restart.** An agent on an SSH host that resumed while maiTerm was still rebuilding its connection could show as dormant in maiLink with none of its new turns. It now reconnects on its own the next time it does something.
- **Claude on an SSH host can read the files and screenshots you send**, even when that host's Claude settings block reading outside the project.
- **Agents use only the maiTerm that runs their tab.** With a development copy of maiTerm also open, agents no longer try the other one first and fail.
- **Deshittify can turn off claude.ai's MCP connectors** in Claude Code.

### Mesh

- **A tab not ready for its mesh shows an amber icon** on the tab itself: an agent that hasn't connected yet, or one without a name. This replaces the old mesh setup window, since agents now connect on their own.

### Tasks

- **Move a workstream to the top or bottom** of the tasks panel, and the panel scrolls while you drag a task near its edge.

### Fixes

- **Holding Cmd+W no longer closes a tab.** Key repeat isn't taken as the second press.
- **The compare view sits in a frame** with tiles shaped like the pictures. Clicking a choice selects it, and you send your answer, with a note, from the view's own bar.

## v3.26.0

maiLink can send audio and video to your agents and let you choose between files an agent offers (now on the desktop too), Codex works better with the Overlord and over SSH, saved sign-ins move to a safer part of the macOS Keychain, and maiTerm is now signed by Flexmark International.

### Signed by Flexmark International

- **maiTerm is now signed and notarized by Flexmark International LLC**. macOS ties some permissions to the signing company, so after this update you may need to turn **Full Disk Access** on again for maiTerm (System Settings → Privacy & Security). Updates keep installing as usual.

### Saved sign-ins (macOS)

- **maiTerm keeps its saved sign-ins in the app's own protected Keychain** — MCP server sign-ins and the setup tokens it hands your SSH tabs. Ones saved by an earlier version stay where they were until you choose **Move** beside them in **Preferences → MCP servers** or **Preferences → Accounts**; until then that server or account shows it is waiting for the move. macOS may ask once per item to allow it.
- **When restoring SSH tabs needs a token that hasn't moved yet**, the window offers to move it first, and the warning about tabs not running as your account comes once per account instead of once per tab.
- **Sign-ins stay readable while your Mac's screen is locked**, once you've unlocked it after starting up. SSH tabs that reconnect while you work from maiLink keep your account, and MCP servers don't ask you to sign in again.
- **Signing in to an MCP server is sturdier**: a stale registration or an empty grant from the server is refused instead of being saved, and the browser sign-in stays offered alongside a Keychain warning.

### maiLink

- **Send audio and video from maiLink.** Recordings and videos up to 2 GB are uploaded to your Mac and handed to Claude Code and Antigravity agents as files, including agents on SSH hosts, where the file is copied over for them. Files you send now stay listed in a re-opened conversation, even when you sent a file with no message.
- **Pick between files on a decision card.** When an agent offers logo variants, mixes of a song or video takes, maiLink shows the images side by side and plays audio or video on one timeline you can switch between, starting each take at the same moment. The agent is told which file you picked.
- **Compare those files on the desktop too.** The same decision card in maiTerm opens a full-window compare view: pictures side by side, audio and video on one switchable timeline.
- **Tell your phones apart.** Paired devices in Preferences show each phone's model and iOS version, and you can rename one there.

### Codex

- **The Overlord follows Codex like Claude.** It sees Codex's commits, imports Codex's plan as tasks on the board, and notices when Codex compacts its context.
- **Approvals from maiLink are safer.** maiLink only alerts for a Codex approval, and only answers it, while Codex's own approval menu is really on screen, and its choices match the menu Codex is showing.
- **Codex now opens in Scrollback** rather than its own full-screen view, wherever you haven't chosen a screen yourself, so its output stays in the terminal's scrollback. Switch it back under **Screen** in Agent Defaults; the setting also reaches the SSH hosts you bridge to.
- **Codex over SSH stays connected** when the SSH tunnel's port changes on reconnect, reaches maiTerm through its own tab's connection, and keeps the host's project settings and tool limits.
- **maiTerm honors `CODEX_HOME`** if you keep Codex's files somewhere other than `~/.codex`.
- **A compact status line for Codex**: ask Codex for maiTerm's status line and it shows the folder, git branch, model with effort, and how much context is used. The skill is there locally and on SSH hosts.

### SSH

- **Reconnecting after a network drop is quicker.** When the connection drops for a moment, tabs get their old tunnel back sooner, so remote agents keep their MCP servers, and hosts reached by more than one name share one connection.

### Browser link

- **Share a Chrome tab with a workspace or a whole window**, not just one agent, with the maiTerm Chrome extension 0.3.0. Pop-ups follow the tab they came from.

### Overlord, tasks and requests

- **The Overlord leaves suspended and archived sessions out** of its views and summaries.
- **Mark all good** approves everything waiting in **For you to check** on the task board at once.
- **A request an agent files for a tab in another window** shows on that tab, names it, and is listed in that window's Loom, so you can answer it on the desktop, not only from maiLink.
- **Locate moved project** has **Show tab** and **Close tab** buttons for the tab it is asking about.

### Windows

- **Preferences stays responsive** while maiTerm looks for Git Bash, which it now finds once at launch.

### Composer, preview and settings

- **The expanded composer floats over the terminal** instead of resizing it, which avoids repainting the agent's screen, and dropping files onto it works reliably.
- **Markdown preview refreshes by itself** when the file changes on disk, and keeps its scroll position when images reload.
- **Image preview zoom is smoother** on large images, and its controls are readable on light themes.
- **The MCP servers' workspace picker** is a compact, searchable grid that tells apart workspaces with the same name in different windows.

## v3.24.0

A tab's tasks now move with it, the Loom's Focus view puts the newest request first, and Claude sessions get their whole 1M context before compacting.

### Tasks

- **Moving a tab takes its tasks with it.** Drag an agent tab to another workspace or window and its tasks and their workstreams go along, instead of staying behind on the old workspace's list. A workstream with the same name in the new workspace is merged into rather than duplicated.

### Claude Code

- **1M sessions use their whole context.** Recent Claude Code versions compact a 1M-context session at about 400k unless told otherwise. Agent Defaults has a new **Compaction window** setting, set to the full 1M wherever you haven't chosen a value, and passed on to the SSH hosts you bridge to.
- **The Overlord checks context against where Claude actually compacts**, so its checkpoints land before Claude's own cut instead of after it.
- **The advisor is on by default** in Agent Defaults, unless you had already set it yourself.

### Loom and tabs

- **Focus lists "Needs you" newest first** and shows how long each card has been waiting.
- **New tabs opened from a pinned tab** appear just after the pinned tabs instead of at the end of the tab strip.

### Mesh workspaces

- **Linking and unlinking no longer interrupts your agents.** They stop getting a message each time you change links; their peer list simply reflects the current links. In the mesh cockpit, link changes are staged and take effect when you click **Apply**.

### maiLink

- **Says "maiLink" rather than "phone"** throughout, and pairing is now **Pair a device**, ready for maiLink on iPad.

## v3.23.0

The Files column's Changed view opens each file as its diff, and linked meshes now connect exactly the workspaces you pair.

### Files column

- **Clicking a file in the Changed view opens its Git diff against HEAD** (contributed by Bhushan Kumar). The diff acts like a file preview: a click replaces it, Enter or a double-click keeps it, and clicking a file whose diff is already open refreshes that diff instead of opening a second one. Images and other files Git can't compare as text open as the file. **Open to the Side** and the menu's **Open** still open the file itself.

### Mesh workspaces

- **Links are now between pairs of workspaces.** Linking A with B and B with C lets B's agents reach both, while A and C stay apart unless you link them too. Meshes you had already linked keep talking to each other exactly as before.
- **Link several at once.** Right-click a workspace and choose **Mesh › Link mesh with ›** to tick every workspace it should reach, then **Apply**. An **Unlink** item sits just below it, the mesh cockpit has an unlink chip for each linked workspace, and hovering a linked workspace's icon in the sidebar lists what it's linked to.

## v3.22.1

SSH tabs come back reliably after a restart, and moving a project keeps your tabs in order and your Antigravity conversations working.

### Fixes

- **SSH tabs no longer drop after a restart.** When maiTerm reopened many SSH tabs at once, each one set its host up over its own connection, and a busy server could refuse the flood and drop your open sessions. Each host is now set up once per login, with at most three setup connections at a time, so a restart with a hundred SSH tabs makes a small fraction of the connections it used to.
- **Tabs keep their order when they wake.** Moving a project, or resuming a suspended workspace, brings its tabs back in the same places in the tab strip instead of regrouping them.
- **Antigravity conversations follow a moved project.** After Move project, resuming an Antigravity conversation runs its commands in the new folder rather than the old, deleted one.

## v3.22.0

Claude Code can no longer quietly bill your shell's API key, accounts warn you before a login runs out, notes keep up with an agent's edits, and the Tasks panel shows where in the flow the agent is.

### Claude Code and accounts

- **Never offer my shell's API key** (Preferences → Deshittification, on by default). If your shell exports `ANTHROPIC_API_KEY`, Claude Code asks whether to use it, most often when your login has expired, and a yes bills that key instead of your account. maiTerm now answers No for you, in `~/.claude.json` and in each maiTerm account, and on SSH hosts you bridge to. The variable itself is left alone, so code you run still sees it.
- **Use the 1-year token for local tabs.** Claude's browser login runs out after about 30 days, even on an account nobody is using. An account with a 1-year token can now use it for its local tabs too (off by default, switched on from the account's card), so tabs restored on that account keep working.
- **Switching accounts checks the login first.** When the account you switch to has an expired login, recently failed to sign in, or is close to the 30-day limit, the switch dialog says so before your tabs reload, with **Use 1-year token for local tabs**, **Mint 1-year token…** or **Sign in again…** right there.
- **Folder trust carries across accounts.** A folder you trusted under one managed account no longer asks for trust again after you switch to another.

### Notes

- **An open note keeps up with an agent's edits.** A note an agent changes while you have it open updates in place. If you were typing in it at the same time, maiTerm shows the conflict instead of saving over either version.
- **Your typing is kept during a conflict.** Switching tab, closing the note or opening another one no longer loses what you typed; it comes back with the conflict when you reopen the note.

### Tasks

- **The running task stays in its workstream**, marked where it sits, so you can see where in the flow the agent is. Tasks flagged for your check move to a **For you to check** section under the flow, labelled with their workstream.
- **Agent text in the panel can be selected and copied, and web addresses in it are links.** Links in task cards open in your browser.
- Agents may now reorder tasks across your stop line. The line stays under its task, so the panel always shows exactly what will run.

### Terminal and agents

- **File paths that wrap across lines are clickable** as one link, and fewer things that only look like paths (version numbers, domain-style names) are linked.
- **After the Overlord's compaction ritual, the agent is told to carry on** with what it was doing.
- **Browser link:** a Chrome tab that was closed or crashed is unlinked from its agent automatically, once maiTerm's Chrome extension updates to its next version.

## v3.21.0

Any program can now tell maiTerm what it's doing, a project's stack can live in its repo, and work you want to look at no longer holds up the tasks after it.

### Program status (OSC 7501)

- **Programs that speak the OSC 7501 status protocol show their state on the tab**: working, done, failed, or waiting on you for a permission, a question or a sign-in. The same state rolls up into the sidebar's workspace dots.
- **A program waiting on you is listed in the Loom's Decisions**, with a Dismiss button. When it's in a tab you can't see, it raises a notification, and so does one that finishes or fails.
- Agent tabs keep using their own agent's status as before.

### Stack

- **Save to repo.** Stack → Save to repo… (in the workspace's right-click menu, or the stack panel's header) writes the stack to a `maiterm.yml` you can commit. Folders are written relative to the repo. Environment values are left blank unless you tick each one to include.
- **Import from a repo.** maiTerm reads `maiterm.yml`, and Solo's `solo.yml`, ahead of `package.json`, Procfile and the rest when it suggests services. A local workspace with no services, inside a repo that has one of these files, offers to import it from the sidebar.

### Tasks

- **"Check it" replaces Review: you.** Work the agent wants you to look at is now marked done and flagged for your check, so it no longer holds up the tasks waiting on it. The row has **Looks good** and **Needs changes**. Needs changes takes a note and sends the task back to To-do, ahead of the agent's other tasks, and its agent is told. Tasks that were in Review: you are converted when you update.
- **Agents can arrange their own list:** reorder tasks, rename and reorder workstreams, and switch on Auto-continue. Switching it off and moving your stop line stay yours.
- **Unpark all.** A parked workstream's menu now offers Unpark all, so it comes back in one step.

### Hive and phone

- **A Hive proposed by an agent is created under that agent's workspace in the sidebar**, with the repeated workspace name dropped from its own ("XYZ BUILD" under "XYZ" becomes "BUILD").
- **On your phone**, with a maiLink app that supports it: each Hive's progress estimate, and Looks good / Needs changes on tasks flagged for you to check.

### Fixes

- **Codex:** forking a Codex agent from the agent bridge works, and reloading the fork resumes it rather than forking again. Pressing Esc during a Codex turn no longer sends a "Finished" alert to your phone, and messages waiting for that agent are delivered straight away.
- **`l` keeps your `ls` colours on macOS** while still making each file name a clickable link.

## v3.20.0

The Tasks panel is now the order your agent works in. Arrange it, then switch on Auto-continue, and the agent takes the next task each time it finishes one, down to a stop line you place.

### Tasks panel

- **The list is the run order.** Workstreams and tasks show in the order they'll be worked, no longer alphabetically. Tasks the agent will start are numbered. Tasks it will pass over are marked with the reason: waiting for your review, for an agent review, blocked, or waiting on another task.
- **Drag to arrange.** Drag tasks to reorder them, move them to another workstream or start a new one. Drag a whole workstream to change when it runs. Shift- or Cmd-click selects several tasks to move together.
- **Send a task to another tab** from its menu, or drag it onto that tab in the tab strip. If an agent is running there, it's told it has new work.
- **Auto-continue.** A switch in the panel's header. Each time the agent ends a turn with nothing in progress, maiTerm hands it the next task. It stops at the stop line, which you drag to where you want it.
- **Who reviews a task.** A task can wait for your review or for the agent's. Under Auto-continue, or when you choose Review now, maiTerm asks the agent to check a finished workstream with fresh reviewers, then mark each task done or send it back with the fix. Agents choose the reviewer, and are told to ask for you when they can't check the work themselves.
- **One menu per task.** Right-click, `⋯` or Shift+F10 opens it: Start now, Move to top, Stop after this, Send to tab, Move to workstream, Set status, Park for later, Unassign from this tab, Delete. The row of small buttons on each task is gone.
- **On your phone too**, with a maiLink app that supports it: the run order, Auto-continue and the stop line.

### Stack

- **A port that's already taken is caught before a service starts**, when maiTerm knows the service's port. If the program holding it looks like this service, you can adopt it or stop it and start fresh. If it's something else, you can retry or start anyway.
- **Services stop cleanly** when you quit maiTerm or close their tab. On macOS and Linux one that ignores ^C is terminated.
- **Web services keep their launch button** when they have a ready pattern, and an address is read only from the service's own startup output.

### Fixes

- **zsh:** your `~/.zprofile` (Homebrew, PATH) still runs, a custom `ZDOTDIR` is honoured, and each tab keeps its own history even though macOS's `/etc/zshrc` resets it. Setting up an ssh host whose login shell is zsh works too.
- **No false "Needs permission approval" from Codex.** Codex reports a permission request for calls it then approves on its own, without ever asking you. maiTerm now alerts only when Codex's approval prompt is actually on screen.
- **Messages to Antigravity and Codex agents in a mesh are delivered** as soon as their session connects, including after Antigravity updates itself.
- **Phone alerts name the workspace before the tab**, so two tabs both called "Claude Code" can be told apart.
- **Phone:** maiTerm tells the app when a chat is muted, so an app that supports it shows no banner for it. You can send images and files to Antigravity agents.
- **"Locate moved project" asks less:** it no longer pops up in unrelated windows, or on restart for Hive and stack worktrees that were deleted on purpose.
- **Sidebar:** the tree line under a nested workspace stays visible when its row is hovered or selected.

## v3.19.0

A reworked sidebar: a filter box, one stack panel, Hives shown under their projects, and every action in the right-click menu. Plus a progress bar for each Hive, Codex's screen in Agent Defaults, and a run of Antigravity fixes.

### Sidebar

- **Type to find a workspace.** A filter box sits under the Workspaces header, and typing while a row has focus goes into it too. Enter opens the first match, Escape clears it. It replaces the Recent strip.
- **One stack panel at the foot.** Stacks no longer open inline and push the list down. The panel shows the active workspace's stack, or the one whose dots you clicked. Each row carries a dot per service (a bar from seven services on), so a crashed service still shows red.
- **Show a workspace under another**, such as a Hive under its project, from the right-click menu ("Show under ▸", and "Top level" to bring it back). Deleting a workspace deletes the ones shown under it too, and the confirmation names them.
- **Rows line up.** Status, name, flags, stack dots and kind sit in fixed columns. The MESH and HIVE badges are now small icons, which gives the names their width back.
- **Actions are in the right-click menu** (also Shift+F10): Rename, Suspend/Resume, Exempt from Overlord, Mute, and Stack and Mesh submenus. Nothing appears or moves under the pointer on hover any more.
- **Delete a live workspace without suspending it first.** The confirmation says what will stop (tabs, agents, running services), and the button has to be held for a second. A Hive among what goes is deleted with its gallery and shared memory.
- **Suspended workspaces are grouped at the bottom.**

### Hive

- **A progress bar for each Hive.** The Queen keeps an estimate of how far the goal has come, with a one-line note, shown under the goal as hers. It's marked stale after an hour, and only Done reads as complete.
- **A crew gauge that reads at any size.** The tile per worker is now one bar: landed, in flight, needs a look, waiting, with retired workers and undone lands counted apart. Anything that needs a look is named in colour, so one stuck worker among 180 still shows.

### Agents

- **Codex's screen in Agent Defaults.** Codex runs fullscreen by default, so its conversation never reaches the terminal's history. Agent Defaults can now set it to Scrollback, here and on ssh hosts.
- **Antigravity:**
  - Permission prompts for shell commands and from custom status lines are recognised, so they reach the Loom and your phone.
  - Two new Deshittification rules, off unless you switch them on: "Auto-allow all MCP tools" and "Auto-allow all terminal commands".
  - The `/maiterm-statusline` skill sets up Antigravity's status line too.
  - Move project carries Antigravity's per-project state.
  - Its replies reach the phone and the Overlord in full.
  - An Antigravity agent's plan steps show on the task board while the Overlord is on, as Claude Code's own list does.
- **An agent that compacts while idle stays idle**, instead of reading as working until its next turn.

### Tasks panel

- **Active tasks sit in their own section at the top**, with a live indicator.

### Fixes

- **No "Command completed" toasts** from tabs you can't see in the tab strip, such as stack services and Hive agents.
- **Window positions survive display sleep** and a change in the number of monitors.
- **A Chrome tab group is named `<workspace>/<agent tab>`** for linked tabs (Chrome extension 0.2.5), and follows a rename or a move to another workspace.

## v3.18.1

- **maiTerm's windows reopen where you left them.** A window that was minimized when maiTerm saved or quit no longer comes back off-screen or zero-sized. On Windows with monitors at different scaling, a window returns to the right monitor at the right size.
- **A tab's phone thread stays on its current chat.** On some machines a reloaded tab's maiLink thread still showed the conversation from before the reload. The phone now follows the chat that is actually sending events.
- **Agents understand an action card's Run button.** A plain command runs in a new tab that opens in the agent's folder and logs into its ssh session first. A one-line `! command` runs inside the agent's own Claude tab, where the agent sees the output.

## v3.18.0

Agent Defaults sets each agent's model, effort and advisor in one place and keeps your ssh hosts in step. Agents can read your Apple Mail, and watch scripts run on Windows.

### Agent Defaults

- **A new Preferences → Agent Defaults section** sets each agent's own defaults in its own settings file, so every session starts with them, with no `/model` or `/advisor` each time:
  - **Claude:** the advisor, the model, effort per model, and how long transcripts are kept.
  - **Codex:** the model, reasoning effort and approvals reviewer.
  - **Antigravity:** agent mode, thinking display and queued messages.
- **Only the settings you tick are managed.** maiTerm never changes an unticked setting, here or on a host. A ticked setting is copied to every ssh host your tabs bridge to, including when you clear it. A change reaches hosts this window is already connected to at once (hosts need `python3`).
- **Choosing an advisor also turns on the switch it needs** when telemetry is off, because without it Claude silently ignores the advisor. The section warns you when something in your settings would still keep it off.
- **Claude keeps transcripts for 500 days instead of 30 on this computer.** maiTerm sets this once, and only where nothing sets a retention already. It isn't copied to ssh hosts unless you tick it. Change it in the same section.

### Apple Mail for agents (Mac)

- **Agents can read your Mail**: list mailboxes, page recent mail, search, read a message or a whole thread, and save an attachment where the agent can open it, ssh hosts included. It's read-only and never opens Mail.app, so nothing is marked read.
- **Off until you turn it on** under Preferences → Mail, and agents see only the accounts you tick there. Hive workers never get it.

### Hive

- **Workers and reviewers consult an advisor.** By default it's the one your own Claude tabs use; Hive settings → Workers and access can pick another model or none, and the Queen can change it under the Settings checkpoint. A model you name that's weaker than the workers' own is refused, since Claude would skip it anyway.
- **Deleting a Hive deletes its workers' Claude chats.** Workers never clean up their own transcripts, so these used to stay on disk. The delete sheet lists them and the toast counts them. The Queen's chats are kept.

### Claude Code

- **Keep the classic terminal UI**, under Preferences → Deshittification, on by default. New Claude Code installs can switch themselves to the fullscreen renderer, where nothing reaches the terminal's scrollback: in maiTerm you couldn't scroll back, search, or keep a session across a restart. If you picked fullscreen yourself it's left alone, and `/tui fullscreen` still opts back in. On an ssh host, maiTerm sets it only where Claude's `tui` setting is unset.
- **Agents stop waiting on you to write their memory.** A shell command that names Claude's memory folder and would have asked your permission is refused at once instead, with a note to use Write or Edit (or to ask you to run a delete). One such prompt stalled a checkpoint before compaction for 25 minutes.
- **Your Claude and Codex settings files are safe from maiTerm's own writers.** One trailing comma in `~/.claude/settings.json` used to make maiTerm replace every setting in it with its hooks. A file maiTerm can't read is now left alone, every writer edits under one lock, and a dotfiles symlink stays a symlink.
- **A `claude -p` an agent runs no longer takes over its tab.** After a restart, two tabs came back as an agent's throwaway probe instead of their own chats.

### Tasks

- **A malformed task call can no longer corrupt a saved task list.** The task tools check every argument's type before anything is saved, and refuse a bad one with what was wrong instead of dropping it quietly. An agent can give each task its own workstream in one `createTasks` call, and a misspelled field is named back with the right spelling.

### Windows

- **Follow-up watch scripts run on Windows**, under Git Bash, with nothing they start outliving the run.

### Terminal

- **Copy works in full-screen apps.** In Claude's fullscreen mode, vim or less, Copy and Cmd/Ctrl+C copy the highlighted text; the menu item used to be greyed out and the keys sent ^C.
- **A reloaded window keeps its agents.** After the page reloads (a WebKit crash, say), agents idle at their prompt no longer read as offline, and the mesh no longer opens its readiness dialog over agents that were all still running.

### maiLink

- **The desktop is ready for one phone paired with several computers**, and for attaching `.log`, `.txt`, `.csv` and `.md` files from the phone. The maiLink app that uses them hasn't been released yet.
- **A reloaded tab's phone thread follows its current chat**, instead of falling back to the conversation from before the reload when the agent goes idle.

## v3.17.1

- **Pushing stays yours.** The Queen can no longer switch on push after land, even when you've handed her the Settings checkpoint. Turning it on always comes to you as a card. Switching it off still follows the Settings checkpoint.
- **Ignore artifact comments respects your own setting.** If you had already turned `CLAUDE_CODE_ARTIFACT_COMMENTS` or `CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT` on yourself, a first launch of this version leaves it alone instead of overwriting it. Values like `true`, `yes` and `on` are read the way Claude Code reads them. If you're coming from 3.17.0, that launch has already set them off: switch the rule off under Preferences → Deshittification to get comments back.

## v3.17.0

A Hive's Queen can now get her workers what they need, and she notices when one is stuck.

### Hive

- **The Queen can change any Hive setting**, not just the worker cap, models, hosts and folders. When a worker can't reach a website or a local database, she can grant the host, socket or tool herself instead of the Hive stalling for hours. Two new checkpoints govern this. **Access** covers hosts, sockets, tools and generator hosts; it's the Queen's by default, so grants apply at once and are logged. **Settings** covers everything else and asks you by default. Raising the budget and changing a checkpoint always come to you as a card. A change applies whole or not at all.
- **Set the defaults once.** Preferences → Hive picks who approves the Queen's access grants and other settings changes for every new Hive.
- **The Queen checks on workers that may be stalled**, every 15 minutes by default (Hive settings → Autonomy → Worker check, 0 for never). She's shown any worker that failed, stopped, has a prompt or a blocker waiting, or has done nothing in that time, along with what to do about it. A Hive whose workers are all busy costs no turn. Each concern is reported once, and again only if it changes.
- **Handed Landing means handed.** When the Queen decides lands, she also lands changes to agent or execution config (CLAUDE.md, `.claude/`, git hooks, CI, `package.json` scripts) instead of sending every one to you.
- **An agent proposing a Hive can include what it needs**: tools, the Queen's model and effort, worker hosts and database sockets. The Create sheet shows them on Review as removable chips, and the phone card lists every grant. Grants are checked when the proposal is filed, so a card never promises access that Create would refuse.
- **A slow land no longer gets stuck.** A long land check (a big `node_modules` copy) could outlast the Queen's tool call and leave the land locked until a restart. Hive tools now finish even if the call that started them is dropped.
- **No more "Command completed" toasts** from Hive agents' tabs. The Queen reports for her workers.
- **A Hive keeps its Overlord-exempt button** in the sidebar while the flag is set, so you can still clear it.

### Claude Code

- **Ignore artifact comments**, under Preferences → Deshittification, on by default. Comments other people leave on an artifact Claude published to claude.ai no longer arrive in your session as prompts, and Claude no longer starts acting on them by itself. It applies on ssh hosts too.

## v3.16.0

Antigravity joins Claude Code and Codex as an agent maiTerm runs. Plus Hives that land into a branch, watch scripts that wait as long as you need, and a Files column that keeps up.

### Antigravity

- **Antigravity CLI (`agy`) tabs are full maiTerm agents.** maiTerm installs its plugin, so an `agy` tab gets maiTerm's tools, reports when it's working, idle or asking, and shows in the Loom, the sidebar and on your phone with its chat, model and context use. It resumes with its conversation after a restart, waits for you at its workspace-trust dialog, and never types over your draft. Its subagents show in its chat with their progress. It's on by default; the ssh bridge, hooks and auto-resume each have a switch under Preferences → AI Agents → Antigravity.
- **MCP servers you add to maiTerm reach Antigravity too**, on this Mac and on ssh hosts.

### Hive

- **Land everything in a branch, then approve the one land into Base.** In branch mode the Queen lands workers' work into the Hive's branch on her own, and asks once, with a card in the Hive and on your phone, to merge the branch into Base. Nothing is pushed.
- **Builders can use a local database.** Hive settings → Workers takes the sockets of databases on this Mac (Postgres, MySQL, Redis), which builders, their jobs and their land checks may connect to. Reviewers get none.
- **Jobs run on the Node version their folder asks for** (`.nvmrc`, `.node-version`, `.tool-versions` or `engines.node`), not the shell's default.
- **A job keeps its whole output** in the Hive's folder, and a failed check names the file, so the Queen no longer re-runs it to see what failed.
- **The Queen stays running after Done.** A message from her column's box or your phone picks the Hive up again, without waiting for her to relaunch.
- **Her decisions open under Needs you** beside her chat, instead of covering the chat that led to them.
- **Builders no longer stall on Claude 2.1.327's folder-trust dialog**, which stopped every builder in a git folder.
- **A HIVE tag sits beside a Hive's name** in the sidebar, and chat drafts survive switching away from a Hive.

### Watch scripts and follow-ups

- **Watch scripts wait until they pass**, instead of expiring after 7 days. An alarm watch no longer needs renewing every week.
- **A script knows when it last ran** (`$MAITERM_WATCH_LAST_RUN`), so after the Mac sleeps it can look back over the gap.
- **A watch on a struggling ssh host keeps going** while the host refuses new sessions, instead of being written off after 10 minutes. It counts as stranded only when it has had no usable connection for 10 minutes while maiTerm still reaches that host another way.

### Action cards

- **A command meant for another agent's tab runs there.** An agent can address a card's command to a mesh peer or bridge partner. The card says which tab and host it's for, and Run types it into that tab.
- **Run works while the agent is busy.** The agent runs the command when its turn ends, instead of the click being refused.

### MCP servers

- **ElevenLabs signs in.** maiTerm now signs in to servers that take a client metadata document instead of registering a client, as ElevenLabs does, with nothing to create on their side.

### SSH

- **Key paths with spaces work.** An ssh command like `ssh -i "/Users/me/My Keys/id" host` used to break every connection maiTerm makes on its own (the agent bridge, Files, the transcript mirror).
- **ssh commands no longer grow with each restart** behind a shell alias that adds options (such as `alias ssh='ssh -x -C'`). That growth gave one host several tunnels on one port, failing with a toast and a sound each time. Commands already saved that way shrink back.
- **A window full of ssh tabs launches faster.** A check those tabs ran twice a second no longer blocks the window.

### Files

- **The Files column catches changes macOS loses under heavy disk load.** When you come back to the window or a command finishes, folders that changed are re-listed. `.gitignore` changes whose events were lost show up too.
- **On Windows, Files watches folders on its own threads**, which fixes a case where a closed folder's watch could block another file operation.

### Other fixes

- **In the Loom's Focus composer, Option/Alt+Enter makes a new line**, as it does in the agent's own input box.
- **Phone answers to an agent's menu wait for each key to show on screen**, and text in an Other answer can no longer cancel the question or jump to its Next button.
- **maiTerm's edits to `.claude.json` no longer race each other**, which could lose one of two changes made at once.

## v3.15.0

SSH tabs that come back by themselves after a drop, and Mattermost posts that wait for your approval.

### SSH

- **Dropped ssh sessions reconnect on their own.** When a connection drops, maiTerm waits until the host answers again, then types the ssh command back in, but only at an empty prompt, never over anything you've typed or run since. An agent tab set to auto-resume on that host gets its resume command once its maiTerm bridge is back. This covers ssh tabs you haven't opened since the last launch too. A host that asks for a password, or a shell maiTerm can't read the command line of, keeps the click-to-reconnect badge.
- **Agents on an ssh host stay connected to maiTerm after a reconnect.** The tunnel they use reclaims its old port on the host instead of moving to a new one. If the host still holds the old port, the tunnel takes it back once the host lets go, so the agents reconnect by themselves.

### Mattermost

- **Agents post only where you've let them.** An agent posts at once only in a thread someone summoned it into, or one whose first post you approved. Starting a new thread, posting once into another thread, or the first post in a thread an agent joined by its link (including one you sent it with `/maiterm resolve`) asks you first, with a card in the Loom's Decisions and on your phone showing the message, the channel, the bot it posts as and any attachments. Chat monitoring now only decides who can summon a tab.

## v3.14.1

### Fixes

- **Hive agents start even when your shell is slow to open.** A Queen or worker's launch line could be cut off before the shell was ready, and the agent never started.
- **The mesh readiness check no longer opens after every restart** when the mesh holds agent tabs you suspended.
- **On an action card, the button reads Send once you type a comment**, since your words go to the agent as an answer, not as "I've done it".

## v3.14.0

Hives that make media: see what each one can make, and set up the providers it lacks without leaving maiTerm. Plus a Run button on action cards, decisions where you can pick several options, and a main window that stays responsive while your agents work.

### Hive media

- **What it can make.** The Create sheet's Tools step, Hive settings and Preferences → Hive show, for video, image, voice, music, finishing and more, which tool on this Mac already covers it and which provider to set up for the rest. It opens on its own when the goal names media.
- **Set up a provider from that panel.** Set up opens a sheet with the one step its route needs: a sign-in for a remote server (fal, ElevenLabs and others) through maiTerm's MCP servers, a key you paste for one that takes a key, or a Homebrew install in a visible tab (ffmpeg, whisper.cpp with its speech model). Verify then checks that the Hive's agents can reach the provider, without spending. In the Create sheet, a tool it makes ready is ticked for you.
- **MiniMax and Meshy run inside maiTerm.** Their servers run on this Mac. maiTerm keeps the key in your keychain and stops each server when it's idle. Their files go into an output folder the Hive's gallery can take. Preferences → MCP servers shows an idle one as Idle, with its tools. maiTerm checks every call, so agents can't make them write outside that folder, read other files or fetch a URL from this Mac.
- **Change a Hive's tools after it's made**, in Hive settings → Tools. Workers get the change at their next launch, and the Queen is told.
- **The Queen can ask for a missing capability.** She files a card naming the recommended provider, what it costs and the network hosts it adds. Approving it opens the setup sheet; from your phone, it starts a Homebrew install when Homebrew is already on the Mac, and anything else waits for you at the Mac. Agents can also suggest media when they propose a Hive.
- **Hive briefs map what the Hive can make**, with which tool, what it spends and how long results last, so workers stop improvising substitutes.
- **The gallery opens on what was made for you.** A worker's screenshots, test reports and notes go under Proof, and you can move anything between the two.

### Hive

- **The header tells you whether the Hive is doing anything:** Working, Waiting on you, Stalled? or Idle, instead of a green Running that stayed on through a stall. A worker that has been quiet for more than 10 minutes with nothing on its way is marked on its card, and the Queen is told.
- **A run result that arrives while a Hive is paused waits on disk** until you resume it, so a restart no longer loses it.
- **A long goal takes one line in the header**, with More to see the rest.

### Asking you

- **Run on action cards.** When an agent asks you to run a command, Run does it. A `! …` line runs in the agent's own Claude tab, so it sees the output. Anything else opens a new tab beside the agent, in its folder and on its host, where a sudo prompt can ask for your password. maiLink serves Run to the phone too, for a maiLink app that shows the button.
- **Pick several options at once.** An agent can ask which of several changes to make as checkboxes, with its recommendations already ticked, and one Send. A question that lists its own choices in its text is refused, so they come as real options.
- **The tasks panel shows each row's age** under its status.

### Fixes

- **The main window no longer slows down while agents work.** Every agent event used to re-check every tab's agent, the Overlord board and the Agent Bridge picker even while hidden, and a working agent's title spinner ran a process scan about once a second.
- **Type `/maiterm-statusline` to install maiTerm's status line.** Typing `/statusline` used to bring up Claude Code's own command, which copies your shell prompt and leaves out branch, model, effort and context.

## v3.13.0

Hive: give a goal to a Queen agent, and she plans the work and runs a crew of sandboxed workers on it. Plus compaction that saves your place first, and browser actions that wait for the page.

### Hive

- **Make a workspace a Hive** (right-click it → Make this a Hive…). A short wizard asks for the goal, the folders, the crew, their tools and any services, with your defaults filled in. Then a Queen agent plans the work, asks you to confirm what done means, and starts workers in waves to do it.
- **Workers are sandboxed and work side by side.** In a git repository each worker gets its own copy on its own branch, and the Queen lands finished work back after a land check you or she sets, with a log and Undo. Workers can install dependencies, run the app they're building and look at it, but reach only the network hosts the Queen grants them (you can change those too).
- **One screen for the whole Hive.** The Queen's chat, a board of workers grouped in waves with what each is doing, and any worker's chat beside it (Shift+click for two). **Needs you** gathers everything any of its agents is waiting on you for.
- **The Queen answers her workers.** Their permission prompts, questions and blockers go to her first, and she brings you only what she can't decide. She can record your answers as precedents and cite them later, and you can take over any question she's holding.
- **Shared memory and a gallery.** Every agent in a Hive reads and writes one memory you can read, edit and pin. Images, video, audio and documents the Hive makes go into a gallery you can filter, tag, compare and export, with how each was made.
- **New goals for a finished Hive.** Give a Done or paused Hive another goal in the same Queen tab, or message her from your phone to wake her.
- **An agent you planned a project with can offer it as a Hive**, or as a new goal for a finished one. The request names the agent, in the Loom and on your phone. On the desktop it opens the wizard filled in from the plan; on the phone, Approve creates it from the plan the card shows.
- **On the phone**, each Hive agent shows its role and status, the Queen's Done report included.
- Preferences → Hive sets the defaults for new Hives: tools, models, how many workers at once, a budget for paid generation, which chats reach your phone, pushing after each land, and rules for every agent.
- **Hives need Claude Code 2.1.295 or newer, on macOS.** On Linux a Hive can be made, but its workers' installs, builds, served apps and land checks don't run yet. Windows has no Claude sandbox for the workers.

### Compaction

- **Agents save their place before compacting.** With the Overlord on, the checkpoint before compaction now has the agent commit finished work, clean up its board rows and leave a note of where it is. It runs earlier: at 35% context (and at least 130k tokens) on an idle agent, or at 55% by interrupting a busy one. It works on Codex tabs too, and, with the Overlord's propose-first mode off, it also runs before Claude's own idle compaction.
- **Compaction no longer posts notifications**, now that it happens often.
- **Context gauges follow the window Claude Code reports**, so 1M-context models no longer read five times too full, and the phone's model picker drops the duplicate `[1m]` entries.

### Chrome extension

- **Clicks, typing, key presses and navigation wait for the page to settle**, and agents can wait for text to appear or go, so they stop guessing how long to sleep. Key combinations like Shift+Tab work.
- **Agents know which tabs you linked**: Claude Code agents are told with your next message, so "check the page" reaches your linked tab instead of another browser.
- **Give a linked tab a purpose note.** With several tabs linked, an agent has to say which one loads a page, guided by your notes.
- **Typing clears fields inside iframes, web components and rich-text editors**, and an address like `localhost:3000` loads without `http://`.

### Asking you

- **Agents ask you through the task board only.** A question they also sent another way used to notify you twice.
- **Overlord rule changes wait for you as a card** on the Overlord tab and in the Loom's Decisions, instead of a window-wide dialog that Escape anywhere rejected.
- **A question's explanation is formatted as written**, and every decision card's text can be selected and copied.
- **A comment you add when answering an action blocker reaches the agent as your answer**, not as "done"; only **I've done it** with nothing typed says done.

### Stack

- **Run a service on another branch or in a worktree** (Run on), up to three copies of one that takes a `{port}`, or use one already running in another workspace.

### Fixes

- **Messages from your phone after you press Stop are no longer lost.** Claude dropped prompts sent after an interrupted turn until one was typed.
- **Answering a question with several parts from the Loom** no longer fails when the terminal is showing a different part.
- **Agent text shown in the Loom and chats can no longer run as HTML** after an unclosed tag, which also lost words.
- **An agent can no longer set auto-resume or trigger variables on another agent's tab**, which could plant a command there.
- **Accounts: Sign in again** for a signed-out account, keeping its token and ssh hosts, instead of removing and re-adding it. A good new token no longer reads as failed on Claude Code 2.1.310, and reloading an account's tabs shows progress and stops waiting on a stalled one.
- **A long question in the Loom** scrolls in its own area instead of running off screen.
- **Tab list menus:** arrow keys move through search results and Enter opens the highlighted tab.
- **A code block that scrolls sideways in a chat** no longer covers the next paragraph with its scrollbar.

## v3.12.0

Files: a project tree beside your terminals that shows what your agents read and change. And an agent can work in several of your Chrome tabs.

### Files

- **A project tree beside the terminals.** Open it with Cmd+Shift+B (Ctrl+Shift+B on Windows and Linux) or the folder button at the top of the sidebar. It follows the folder of the tab you're in, and it works for ssh tabs too, browsing the folder on that host (with `python3` there; without it the tree is read-only). It opens, closes and changes width only when you do.
- **Git at a glance.** Names are coloured by their git status, the branch shows at the top with how many files changed, and Changed narrows the tree to just those. Compare with HEAD shows a file's changes.
- **Find any file** with `/` or Cmd+F in the tree, as you type.
- **Work with files in place.** Make, rename, duplicate, cut, copy and paste files and folders, drag them between folders, or drop files in from Finder or Explorer. Delete (Cmd+Backspace on macOS) moves to the trash, and Shift+Delete (Cmd+Option+Backspace) deletes for good after you confirm. Cmd+Z undoes a rename, move, copy or new file, and a trash on Windows, Linux and ssh hosts; on macOS the trash note offers Show in Trash instead. Editor tabs follow a file you rename or move, and maiTerm asks before trashing unsaved work.
- **Drag a file onto a terminal** to put its path on the command line, never sending it, or, for a file on this computer, onto the composer to attach it. Dropping files on an agent tab is refused while a permission or trust dialog is open, where the drop's keys used to answer it.
- **See what your agents are doing.** A file lights up as an agent reads it, and marks show what each agent changed this turn and this session, in that agent's colour. A closed folder shows how many files inside it agents changed this turn. The Turn and Session views narrow the tree to those files, and for files on this computer, Compare with Turn Start or Session Start shows exactly what an agent changed.
- **Agents can use it too:** show you a file in the tree, see what you've selected there, and ask which files were read or changed.
- **Preview tabs.** A single click opens a file in an italic preview tab that the next click replaces; double-click the tab, or edit the file, to keep it. Turn this off in Preferences → Files → Preview Tabs. Reveal in Files on a tab's menu shows its file or folder in the tree.

### Chrome extension

- **It's on the Chrome Web Store.** Preferences → Chrome extension links to it; loading it unpacked is still there for a copy newer than the store's.
- **An agent can work in several of your tabs.** You can link more than one tab to an agent, and a popup a linked page opens joins it. Each agent's linked tabs sit in a Chrome tab group named after it, and go back where they were when the link ends.
- **maiTerm shows what's linked.** An agent's tab shows a browser mark, with the pages in its tooltip, and linking a tab posts a notification. The mark, or the extension's Linked tabs list, brings a linked tab to the front, and the extension lists the agent tabs you used most recently first.
- **A password manager's autofill popup no longer ends an agent's session.** Chrome won't let the agent into a tab while the popup is open, so the agent waits a few seconds and then asks you to dismiss it.

### Fixes

- **Clicking a file path in a terminal opens the editor tab already showing it**, instead of a second tab, whatever way the path is spelled. The same path on an ssh host and on this computer are kept apart, and a file open in another workspace switches you there.
- **Files on ssh hosts open in the editor** when the host is reached with options like `-p`, `-i` or `-J`, or with a password.
- **Undo in an editor tab that was switched to another file** no longer brings back the previous file's text, which Cmd+S could then save over the new one.
- **A second maiTerm can no longer start on the same data**, such as by running the app's binary directly, where it resumed every agent a second time.
- **One question rings your phone once**, even when an agent asks it two ways at once.
- **A notification about an agent's request or a watch script opens it on that tab's terminal**, not the Loom.
- **An answer you were typing into a question's card survives leaving the tab.**
- **Cloning an ssh tab into a folder with a space in its name** no longer ends the session.
- **Pasting or dropping a file path into PowerShell or cmd quotes it the way they need.**
- **Folders with accented names**, like `café`, show correctly in a tab's folder.
- **An editor tab is retitled when its file is renamed**, unless you named the tab yourself.
- **Double-clicking a menu item no longer clicks what was under the menu.**

## v3.11.0

Agents can work in your own Chrome tab, browse a chat channel, and maiLink moves to a new port.

### Chrome extension

- **Link a tab in your own Chrome to an agent**, and it can diagnose and drive that tab: read the console and the network, including the body a failing request returned, read the page, click, type, navigate and take screenshots, all in your signed-in session and in the background. Only you link a tab, from the extension's icon; each agent can use only the tab linked to it. Turn it on in Preferences → Chrome extension; until the extension is on the Chrome Web Store, Load unpacked… there walks you through installing it. Works in Chrome and other Chromium browsers such as Brave and Edge, and Arc on macOS.

### Agents

- **Agents can read a whole Mattermost channel**, newest threads first and a page at a time, not only the threads bound to their tab.
- **The Overlord's recovery only restarts an agent that has stopped.** It no longer types `/maiterm init` into tabs, since agents register themselves when they start. A tab whose agent isn't registered offers Restart agent and Reload tab instead of Re-bind.

### maiLink

- **maiLink now listens on port 27365 instead of 8765.** 8765 is a common default for test servers, and stopping one by its port could quit maiTerm. **Pair your phone again** after updating; the QR code carries the new port.
- **maiLink has its own section in Preferences**, with the pairing button, instead of sitting inside AI Agents.
- **A phone you paired again no longer gets every notification twice.**

### Fixes

- **The mesh readiness check no longer opens while agents are still coming back** after a restart.
- **Restarting maiTerm from one window no longer lets other windows close tabs** on the way out.
- **A new tab cloned from an ssh tab no longer types its setup into the remote shell twice.**
- **Claude can save memories without asking** when its memory folder is a link into the project's repo.

## v3.10.0

A new icon and wordmark, and messages reach a busy agent instead of waiting for it.

### A new look

- **maiTerm has a new icon and wordmark**, in the same style as the rest of maiSoft's apps: "mai" in warm stone over "term", in Poppins. They replace the dots icon and the old monospace wordmark, in the Dock, the sidebar and the installers.

### Messages to busy agents

- **A busy agent gets your message now, not when its turn ends.** A task answer from the Loom or a corner card, an Overlord directive, a follow-up or a rule step is typed into an agent mid-turn, which queues it or takes it into the work it's doing, just as when you type it yourself. A message waits only when a dialog is open in the agent's tab, when you have a draft in its box, or while you're typing.
- **An Overlord directive sent to a long-running turn waits for that turn's reply**, instead of giving up after 15 minutes and sending the directive again.
- **Claude's "Press up to edit queued messages" hint no longer counts as a draft**, which held every later message until the turn ended.

## v3.9.0

Claude on Windows: a setup wizard, Git Bash by default, and maiTerm now knows which tab a Claude session is in.

### Windows

- **Set up Claude on Windows.** A wizard checks for Git for Windows, Claude Code, whether `claude` is on your PATH, an older Claude Desktop taking over the `claude` command, and WSL. Each gap has a button: install Git or Claude in a visible tab (Git through winget, Claude with Anthropic's official installer), switch new tabs to Git Bash, or add Claude to your PATH. Fix everything does it all at once. It opens by itself the first time maiTerm finds something missing, and any time from Preferences → Default Shell → Check Claude setup.
- **Git Bash is the default shell when Git for Windows is installed.** Claude uses Git Bash to run its commands and maiTerm's hooks, so it's the recommended shell. The new Automatic setting picks Git Bash when it's there and PowerShell when it isn't; if you chose a shell before, you keep it. Git Bash is found wherever Git is installed, and it starts as a login shell.
- **maiTerm now knows which tab a Claude session is in on Windows.** Tabs never got their identity there, so tasks, the Overlord, follow-ups and the phone couldn't reach Claude sessions in them.
- **New tabs find `claude`** even when its installer left it off your PATH, ahead of an older Claude Desktop's own `claude`, and tell Claude where Git Bash is.

## v3.8.0

Agents can start agents on your ssh hosts and reload tabs, and a round of fixes.

### Agents

- **An agent can ask for a new agent tab on an ssh host**, in a folder there. The approval card says it runs on that host, and the tab comes back after a restart like any ssh tab: the connection, the bridge and the agent.
- **Agents can reload a tab or a window.** An agent reloads its own tab at once, as Cmd+Shift+R would, and only when it will come back on its own and you have nothing typed in its box. Reloading another agent's tab, or a window, is a request you approve; the card says whether the agent comes back and warns about unsaved editors, naming them in the agent's own window.

### Fixes

- **A `!` command sent from your phone runs as a shell command** in Claude's bash mode, instead of reaching the agent as words.
- **A new tab no longer vanishes** when another tab in the same pane is reloaded at the same moment.
- **Preferences:** the sidebar scrolls when its sections don't fit the window, and the window has a single title bar.
- **Loom Focus:** the "how far back" picker is a visible button beside the Recent heading.
- **The About box and installer name Flexmark International Inc.** as maiTerm's owner.

## v3.7.0

MCP servers through maiTerm, muting a tab, and what an agent waits on shown on its own terminal.

### MCP servers through maiTerm

- **Sign in to a remote MCP server once, and every agent gets it.** In Preferences → MCP servers, add a server by its URL; Check finds out whether it needs no sign-in, a token, or a browser sign-in. maiTerm keeps the sign-in in your keychain and refreshes it, and Claude (under every managed account) and Codex each see the server as one of their own, with its tools unchanged. Claude on your ssh hosts gets them too, through your own maiTerm, so on a shared host each person's agents use their own sign-in. A server can be limited to some workspaces.
- **A server that goes down keeps its tools.** A call answers with a sentence the agent can pass on, instead of the tools disappearing mid-session. Claude picks up a server's tool changes at once; Codex at its next session.
- **Agents can offer it.** Asked to install an MCP server, an agent can present maiTerm as an option, and adding it is a request you approve on its card or on your phone. A URL that could carry a key is refused.
- **Servers you installed directly are left alone.** If one is also served by maiTerm, Move to maiTerm removes the direct copy when you click it.

### Mute

- **Mute a tab or a whole workspace** (right-click → Mute notifications). It sends no toast, OS notification, sound, bell or phone push, permission and question alerts included, while anything waiting on you still shows in the Loom, on the terminal and on the tab. A struck-through bell marks it. An agent can mute a tab or workspace when you ask it to.

### Decisions on the terminal

- **What an agent is waiting on you for shows on its terminal**, as a pill in the lower right; a click opens the same cards the Loom uses. A tab that isn't on screen shows a coloured count in the tab strip, and the task panel shows each question as a button that opens its card. The card never opens by itself, and hiding it or answering the last one gives the keyboard back to the terminal.

### Tasks

- **A task an agent names by its id is shown by its title** in questions, options and notes, on the desktop and on your phone.

## v3.6.0

Agents can ask for a bridge to another agent, and a round of fixes.

### Agent requests

- **Agents can ask to bridge to another agent, or to close their bridge.** A 1:1 bridge (connecting to a tab in the same window, or forking it into a new tab) is a request you approve in the Loom or on your phone, like a mesh change. For an agent running over ssh, the card says the copy runs on that host and shows the exact command.
- **The Loom's Decisions shows only the requests filed in that window.** Windows stay separate; your phone still sees them all.

### Fixes

- **A tab started for a new conversation now resumes it** after a restart or a project move, instead of starting a fresh one each time.
- **A question you answer from your phone or the Loom closes properly**, instead of still showing as waiting until the agent's turn ended.
- **Typing an answer in Loom Focus keeps its focus**; the card no longer redraws under you every few seconds.
- **ssh through a full path or autossh**: clones and reconnects run your own program and never copy maiTerm's private connection details into a cloned tab or a shared workspace file, and a shared workspace whose ssh command names an unexpected program is refused at import.

## v3.5.0

Agents can organise your tabs, meshes and maiTerm itself, and ask you first wherever it matters.

### Agents that organise, with your approval

- **Agents can move tabs and workspaces, and see how your meshes are laid out.** Anything that changes which agents can talk to each other (making a workspace a mesh, linking or unlinking meshes, a move that changes a tab's mesh) and restarting maiTerm, optionally installing an update first, is only a request. It appears as a card in the Loom's Decisions and on your phone, worded by maiTerm, and nothing happens until you approve it. An agent asking you a question, or Claude's permission dialog, doesn't count as approval.
- **Agents can ask for a new agent tab** (Claude Code, Codex or Gemini, in a workspace and folder of their choosing), always on an approval card.
- **Your phone rings for these requests**, and you can approve or deny them there.

### Mesh

- **In linked meshes every agent is named Workspace/Tab**, so two "Backend" tabs in different workspaces can't be mixed up. A message to a name that no longer matches is refused with the current names instead of guessed.

### Fixes

- **Move project works on Windows**: Claude's prompt history and Codex conversations follow the folder, paths keep their own slashes, and links inside a moved session are recreated rather than lost.
- **The Loom composer never types into your draft.** A message it can't deliver around a draft in the agent's input box comes back to the composer with the reason, your text kept.
- **Only your paired phone can answer for you.** Permission and task answers and approvals over maiLink no longer accept the local developer token, which any program on your computer could read.

## v3.4.0

maiTerm now works with Claude Code from the inside, through a Claude Code mod, instead of pressing keys in its terminal.

### Claude Code tabs, through a mod

- **Every Claude tab, local or ssh, now loads a small maiTerm mod** (on Claude Code versions that support mods; older ones keep working the old way). It is how maiTerm knows which tab an event came from, how answers reach Claude, and how messages get delivered.
- **Answers from your phone, the Loom or the Overlord are given by meaning, not keystrokes.** "Yes" and "No" are picked whichever row they sit on, a "No" releases the tab, and multi-select and "Other" answers to an agent's questions work. An answer that doesn't take is withdrawn whole instead of leaving half of it typed.
- **Messages no longer wait for your draft.** Phone messages, follow-ups, Overlord directives, mesh messages and Mattermost replies go to Claude between turns around whatever you're typing, and never into it.
- **Agents in maiTerm tabs can't message other Claude sessions on their own.** Claude Code lets sessions on the same machine talk directly; in maiTerm the mesh, which you set up, is the only way across.
- **ssh tabs stream as the agent writes**: text before a slow tool call reaches the phone and the Loom as the tool starts, not when it finishes.

### Overlord

- **Rules you fire yourself — the composer's bolt, or from your phone — aren't held up by a background subagent.** A compaction no longer stalls while a subagent review runs, and every step waits out a draft in Claude's input box instead of typing into it or giving up.

### Phone and Loom

- **A Claude dialog that isn't a permission** (like Claude's own "Enable hot reloading?") no longer leaves a tab stuck asking for permission, and the phone no longer offers guessed Yes/No buttons for it.
- **The phone stays connected**: a phone that was answering was sometimes dropped as unresponsive.
- **Chats open and the chat list loads much faster with many tabs**: conversations are read as they grow instead of re-read from the end each time.

### Smaller

- **A mesh introduces only peers whose agent is running**; parked ones are a count, and still reachable.
- **Moving a background tab to another workspace leaves you where you are**, and a move to another window no longer jumps to that window.

## v3.3.0

Move a project folder without breaking anything, link mesh workspaces, and the Overlord stops asking you the same question twice.

### Move project

- **Workspace menu → Move project…** moves a project's folder, and everything that points at it follows: tabs (open and archived), services, editors, follow-ups and their approvals, and each agent's own record of the project — Claude's sessions, memory and trust, Codex's trust and threads, Gemini's registry. Agents in the folder are paused before the move and woken after it, and nothing moves unless every window is ready.
- **A tab whose folder has gone missing** opens in your home folder instead of resuming into nothing, and asks you where the folder went.

### Overlord

- **One question, one prompt.** The Overlord agent no longer asks you about something a tab is already asking you — that prompt is already on your board, in the Loom and on your phone.
- **New: let the Overlord agent answer escalations** (Preferences → Overlord, off by default). Tabs then bring their decisions to it instead of you, and it answers from a playbook of your standing answers, asking you only when the playbook doesn't cover a consequential call. When it does ask, it can propose your answer as a new playbook entry for you to approve.
- **The checkpoint before compaction is one step, not two.**

### Your drafts are safe

- **Nothing maiTerm types sends your half-typed message to Claude Code.** Phone messages, mesh and bridge messages, Mattermost pickups, task answers and board notices all wait until Claude's input box is empty, then go in order. On the phone, a held message shows as held.

### Mesh workspaces

- **Link mesh workspaces** in the same window from the workspace menu, and their agents work as one mesh: one roster, one set of topics, each peer tagged with its workspace. Unlinking splits them again.

### Follow-ups and tasks

- **Watch scripts from an ssh tab run on that host**, not on your Mac, and the approval card names the machine.
- **Agents can delete tasks and whole workstreams** — never another tab's work in progress, or a task something unfinished still depends on.
- **Dismiss a question already handled in the tab** — Dismiss on the card, or "Already handled" on the phone — and the task goes back to Active without interrupting the agent.

### Loom and phone

- **Images an agent shows by file path appear** in Loom Focus and on your phone, including from ssh tabs.
- **Loom Focus stays on the newest message** unless you scroll up yourself.
- **Subagents that finish while their parent is busy now show as finished** on the phone.

### Lighter and faster

- **Terminals keep 3,000 lines of scrollback by default instead of 10,000** — a full terminal took ~40 MB of memory, now ~13 MB. A profile still at 10,000 moves to 3,000 once; any other value you chose is kept, and you can pick 10,000 again in Preferences.
- **Faster launch and far fewer disk writes**: state saves are batched, and the scrollback database is no longer rewritten at every startup.
- **On Windows, installing an update no longer loses unsaved state.**

### Fixes

- An agent writing a memory file through the shell no longer sits at a permission prompt for hours; it's told to use its edit tools instead.

## v3.2.1

- **Your phone rings when an agent asks a question on one of its tasks, or wants a watch script allowed.** Once per new question or script, and you can turn either off per phone like the other kinds of push.
- **Loom Focus pins a chat with a watch script waiting** under Needs you, previews it, and lets you allow it right there.

## v3.2.0

Watch scripts are asked like every other question, and you can allow them from your phone.

### Watch scripts

- **A script waiting to be allowed is a Decision.** "Allow this watch script?" appears in the Loom's Decisions alongside the questions on your tasks, in the tab's task panel and at the top of its follow-ups list, with **Allow** and **Don't allow**. Inside maiTerm, its notification stays until you've answered it anywhere, and opens Decisions.
- **Don't allow tells the agent.** It used to remove the script in silence, so the agent waited for something that would never come. Now it hears the script won't run.
- **Allow them from your phone.** The same card reaches maiLink, and your answer applies only to exactly what the card showed — the script, its folder, its schedule, how long it may run and its message. Needs the matching maiLink update.
- **The follow-ups list reads more simply.** Each row starts with what it's waiting for, the script and the add-your-own form fold away, and the buttons say **Send now** and **Remove**. The clock badge on the tab opens it.

### Updates with several windows open

- **One window installs; the others follow.** A second window no longer downloads the update again, or offers Install after the first window has installed it.
- **Install & Restart restarts once**, saying "Saving state and restarting…" while it does. If saving state hangs, it restarts anyway after 15 seconds, and a relaunch that fails tells you to quit and reopen.

### Fixes

- **Clicks on the controls inside a tab work** — the follow-ups badge, unpin and SSH reconnect were being taken for the start of a drag.
- **The Loom's Focus chat stays at the bottom while a prompt card opens**, and a fold you've just opened at the bottom stays open.
- **Your own messages are no longer mistaken for the Overlord's**, including after a tab reload.

## v3.1.0

Two Claude Code annoyances switched off by default, a steadier Loom, and services that come back as you left them.

### Deshittification

Two new rules, both **on by default**. maiTerm applies each one once; switch it off in **Preferences → Deshittification** and it stays off. Both are applied on hosts you've bridged over SSH as well.

- **Stop asking to write memory.** Claude Code is meant to write to its own memory without asking, but it misses this whenever its config folder runs through a symlink — which every maiTerm account does. So it asked about every memory, and refused outright in auto mode. maiTerm now approves those writes. Anything that doesn't really lead into a memory folder still asks.
- **Disable Remote Control.** Your sessions aren't exposed to claude.ai/code or the Claude mobile app, and Remote Control never starts by itself. If you'd already turned Remote Control on, maiTerm leaves your choice alone.

### Workstream Loom

- **What maiTerm typed is told apart from what you typed.** In Focus, messages the Overlord sent or maiTerm sent on your behalf fold away from your own.
- **Choose how far back idle chats are listed**, from today to the last 30 days, on the section heading in Focus.
- **The prompt card holds still while you type an answer**, instead of being redrawn under you.
- **Questions are answered more safely.** An answer goes in only while that question's own options are on screen, never into whatever replaced it.
- **The Overlord header's Triage count reads "to triage"**, so it no longer looks like a second "needs you" count.

### Workspace stack

- **Your services come back as you left them.** One that was running when you quit maiTerm starts again at launch, in every workspace, and one running when you suspended a workspace starts again when you resume it. One you stopped stays stopped.
- **Reloading a window no longer leaves running services marked stopped** and unable to start again.
- **A service started right as its shell opens is no longer recorded as having exited** straight away.

## v3.0.0

Work with every agent from one screen, and let them come back to the work on their own.

### Workstream Loom

**Cmd+Shift+J** opens the Loom, the new home view of the Overlord deck. It spans the whole window, and a filter narrows it to one workspace.

- **Focus — talk to your agents without their terminals.** It lists the chats that need you, the ones working now and the recently active ones, the way the phone does. Pick one to see its conversation condensed and the work it's carrying alongside. Reply from a composer that takes attachments. Answer its permission prompt, its question or Claude's folder-trust check where you are, and switch its model and effort from the chat header.
- **Weave — who is working on what.** Each agent is strung to the tasks it carries: moving while it works, waiting when it's stuck, dotted to what a task depends on. Work that claims to be moving but hasn't been touched in two weeks fades.
- **Decisions — every question waiting on you**, oldest first, answered in place.

The Fleet view is folded into Focus: an agent's state, context, running ritual and **Release** now sit in its chat header.

### Agents ask, and you answer once

- **A blocked task says what it's waiting for.** Agents can put a question on a Blocked task — a decision with options, something only you can do, or something outside maiTerm. You see it on the task, in Decisions and on your phone.
- **Your answer goes straight back to the agent**, and the task moves back to Active. You can also dismiss a question without answering.

### Follow-ups

Agents can schedule their own next prompt into their own tab:

- **When it fires:** at a time, when a service comes up or stops, or when a task finishes. An agent can also write a **watch script** that checks a condition without waking the agent, which is the recommended way to wait on something. A watch script runs only after you approve it on a card that shows exactly what will run.
- **How it arrives:** between the agent's turns, and never over something you're typing. If the agent has exited, maiTerm restarts it first, but only at an empty shell prompt.
- **Where you see them:** a clock badge on the tab, and **Follow-ups…** in the tab menu, where you can deliver one now, cancel one or add your own.

They're on by default and work while the Overlord is on: **Preferences → Overlord → Enable follow-ups**.

### Windows and workspaces

- **Move a workspace or a tab to another window** with its processes still running: **Move to Window** on the workspace menu, **Move to** on the tab menu.
- **Window → Reload Current Window brings back SSH tabs that dropped.** After an outage, tabs whose connection was to the host they resume on reconnect by themselves; the rest get their disconnected badge back, rather than sitting at a local prompt.
- **Turn the mesh on or off from the workspace menu.**

### From your phone

- **Claude's "Is this a project you trust?" check is now a card you can answer**, instead of a dead end that the Initialize button turned into "No, exit".
- **Permission cards show the options Claude is actually offering.** Previously a tap on "Yes, don't ask again" could reject an edit when Claude offered only Yes and No.
- **Answer the questions agents are blocked on.** Needs the matching maiLink update.
- **Switching model no longer stops at Claude's "Switch model?" confirmation**, which the phone couldn't see.

### Fixes

- **Opening a shared workspace runs nothing you haven't reviewed.** The import lists every command it would run — agent starts, SSH connections, services that start on their own — and runs only the ones you approve.
- **Approving a permission during an Overlord ritual no longer aborts the ritual.**
- **A trigger's Send Command now runs in an agent's input** instead of sitting there unsent.

## v2.7.0

Permission prompts that reach your phone, and an Overlord that no longer gets stuck waiting.

### From your phone

- **Permission prompts no longer vanish.** While a background subagent kept working, its parent's permission prompt could disappear from the phone within a second, leaving it visible only in the terminal. It now stays up until it's answered. When maiTerm can't tell which of several calls is asking, the card says "Permission requested" instead of naming the wrong one.
- **Choose which pushes each phone gets** — turn off "Agent finished", say, and keep the ones that need you. Needs the matching maiLink update.
- **See which account a chat is running as**, and switch the active account from the phone. Needs the matching maiLink update.

### Overlord

- **Release a stuck directive by hand.** A directive nobody would ever answer used to hold its tab for 15 minutes. Release it from the awaiting-reply chip or the unacked card.
- **`/model`, `/effort` and `/compact` sent through Overlord no longer lock the tab.** They never answer, so each one used to hold the tab until it timed out.
- **A tab that's compacting counts as busy**, so nothing types into it halfway through.

### Fixes

- **The updater shows its progress.** A percentage while downloading, then Installing. Dismissing the banner no longer hides the Restart button.
- **Revoking an SSH account token** — the account card now shows when the token was minted, which is how you pick it out on claude.ai under Settings → Claude Code → Authorization tokens. An expired token is no longer sent to hosts.

## v2.6.0

Be more than one Claude account at once, and hand a whole workspace to someone else.

### Agent accounts

Claude Code has one login slot. maiTerm can now hold several, in **Preferences → Accounts**.

- **Every tab starts under the account you've made active.** Pick your client's account and open a tab, pick your own and open the next — both run side by side. Off until you set it up. Tested on macOS; on Linux it's new and untested, and it isn't on Windows yet.
- **maiTerm never holds the login.** Each account is its own config directory, and Claude Code signs in, refreshes and signs out of it itself. Your hooks, skills, permissions and MCP servers are shared into every account, so a tab behaves the same whichever one it runs as.
- **A second sign-in doesn't hand you back the first.** Your browser is still signed in, so the sign-in opens in a private window — or copies the link for you, on a Safari-only Mac.
- **Verify tells you who is really answering.** A stray `ANTHROPIC_API_KEY` outranks a login and still looks signed in; Verify reports the identity that actually resolved.
- **Switching doesn't move tabs already running.** maiTerm says so, and offers to reload them — everything, one window, or one workspace.
- **SSH hosts, if you want them.** An account can mint a long-lived token that maiTerm hands to your SSH tabs — on every host, or the ones you name — so a remote agent runs as that account too. Those sessions can't use Remote Control or claude.ai connectors.

### Share a workspace

- **Right-click a workspace → Share workspace…** writes a `.maiterm-workspace` file: its layout, tabs, repos and services. Never your scrollback, sessions or preferences, and a service's environment values only if you tick them.
- **Open it on another machine** — File → Import Shared Workspace…, or double-click the file — and maiTerm clones the repos that are missing, rebuilds the tabs and relaunches the agent tabs. New, so try it on something small first.

### Five light themes

Tokyo Night Day, Catppuccin Latte, Gruvbox Light, One Light and GitHub Light.

### Fixes

- **Agents on an SSH host survive the laptop sleeping.** A dropped link could reconnect on a different port, and every agent already running on that host lost maiTerm — its tools all answered "Unable to connect". The reconnect now reclaims the port it had.
- **Overlord no longer types `/maiterm init` into your tabs.** Agents bind themselves now. If you'd edited that rule, your copy is kept as your own.
- **A duplicated workspace's services no longer share status and restart timers with the originals.**

## v2.5.0

Your services now tell maiTerm where they are, and maiTerm listens.

### The stack knows the address

- **The port fills itself in.** A dev server announces where it's serving the moment it comes up, and maiTerm reads that off its output — no configuration, no sockets sniffed. The sidebar shows the address, the service goes green, and every agent in the workspace is told the same thing.
- **Open it in your browser.** Shift-click a service, use the `↗` on its row, or pick `Open http://localhost:5173` from its right-click menu. Only for services actually serving something a browser can open, and only while they're running — no links to a port that may now belong to something else.
- **It waits for the service to speak.** The terminal echoes the command maiTerm typed, so a command like `uvicorn app:app --port 8000` would otherwise "announce" a port before the server had started. And `Port 3000 is in use, trying 3001 instead.` names the port a service *didn't* get, printed before the one it did — both are ignored, so the address you see is the one it's actually serving.
- **Your ready pattern works now.** A service that announces itself in some way maiTerm doesn't recognise can carry a regular expression, optionally capturing the port, and that takes over. The field has been in the service settings all along; it finally does something.
- **`waitForService` waits for the real thing.** It used to settle for "the command has started", which for a dev server is well before it has bound a port — an agent that waited and then called the service got a connection refused. It now waits until the service says it is serving.

## v2.4.0

Your project's services — the dev server, the API, the database — become something the workspace runs and every tab can see, including your agents. The task board learned to hand work between tabs. And Overlord stopped nagging about things that were already fine.

### The workspace stack

A workspace can now declare what its project runs, and maiTerm runs it.

- **Import what the project already declares.** Right-click a workspace → Import from project, and maiTerm reads its `package.json` scripts, a Procfile, a compose file, a justfile or a Makefile, and offers them as a checklist. The dev-shaped ones come pre-ticked.
- **Start, stop and restart from the sidebar.** Each service shows a status dot, its port and its uptime under the workspace row, and the workspace row itself carries a rollup dot. Services marked auto-start come up with the workspace.
- **A crash restarts itself,** backing off each time, and stops after five in ten minutes rather than thrashing forever. Stopping a service cancels that, and Ctrl-C in its own console counts as a stop, not a crash.
- **Watch one without giving it a tab.** Click a service and its console opens over your work; click your work, press Escape, or click the service again and it's gone. It never resizes the tab you're in, and nothing you do in that drawer can stop the service by accident.
- **Your agents can see it.** A new session is told what this workspace runs and what state it's in, so it stops trying to start a dev server that's already up. Agents can read a service's log, start or restart one, wait for one to come up, register a new one, and report the port they found. They cannot remove a service you created.

Prefer to keep your agents out of it? One switch in Preferences takes away the tools and the briefing. The services stay yours to run from the sidebar.

### The task board

- **An agent can hand work to another tab** — the receiving tab is told, in its own session, rather than having the request typed into its terminal.
- **Tasks can depend on each other.** Block a task on another, name a prerequisite that's still parked, and a blocked row can say why in its own words. `listTasks` now answers "what can I actually start", and won't flood a session with a board's worth of history.
- **An agent can retract work it shouldn't have created** instead of being forced to mark it done or shelve it.

### Overlord

- **A blocked card withdraws itself** when the tab it's about says it isn't blocked any more.
- **It stops asking you a question the tab is already asking you** on screen.
- **Working agents are no longer reported as ignoring you.**
- **A jammed tab is no longer mistaken for an idle one** — the clock alone said it was fine.
- **The board's cards can be dragged between lanes again.** They could not be dropped, in any lane.

### Fixes

- **Agent Bridge and the mesh work on the same tab.** A mesh member's reply to its 1:1 partner went to the mesh instead, and a tab in both had two delivery queues competing for one terminal.
- **The comms badge tooltip names the right menu item** on a tab bound to more than one thread.

## v2.3.0

A new Preferences section that switches off the parts of an AI agent that work for its vendor rather than for you. Windows you can name. And your phone can finally tell you what an agent is actually doing.

### Deshittification

A new Preferences tab that strips the vendor-serving bits out of your coding agent — Claude Code for now, one toggle each or the whole group at once.

- Telemetry, error reporting, `/bug`, `/feedback` and feedback surveys — off.
- `Co-Authored-By: Claude` and `Generated with Claude Code` out of your commit messages: through the setting, and through a git hook that strips them anyway should that setting stop being honoured. Your repo's own hooks still run.
- The rules travel to the hosts you bridge to, so an agent on a remote server gets the same treatment.

These write to the agent's own config rather than maiTerm's, so what's on disk *is* the toggle — undo one by hand elsewhere and it reads back as off.

### Name a window

Double-click the middle of the titlebar. The name belongs to the window instead of following whichever workspace is active, and it shows up in Mission Control, `Cmd+Tab` and on your phone. Clear it and the workspace name comes back.

### From your phone

- **"working…" now says what on.** When an agent hands work to a subagent, that shows up as its own row — what it was asked to do, how long it's been at it, and its latest line of progress.
- **A live status line**: the tool an agent is running, and what it's running it on.
- **The play button tells the agent.** It used to move a task to Active and stop there — Active on the board, with nobody working on it.

### Fixes

- **Menu items act on one window again.** Reload Current Tab was restarting the active tab in *every* open window; Clear Back/Forward History wiped every window's; Export and Import State opened a file dialog per window.
- **File ▸ New Window and Duplicate Window work when you click them** — they had only ever worked as keyboard shortcuts. ([#4](https://github.com/Flexmark-Intl/maiterm/issues/4))
- **A duplicated window keeps its name.**
- **Windows stay where you put them when the screens are off.** Launching with the displays asleep used to move every window, for good.
- **A dropped SSH session raises its badge again,** so there's something to click to reconnect.
- **A chat reply can't land in your shell** when the tab's agent is suspended rather than running.

## v2.2.0

Your phone can run the board now, not just watch it. Codex tabs work the way Claude tabs do. And a window full of agents got a lot lighter.

### From your phone

- **Edit the task list.** Add a task, retitle one, move it between lanes, or hand it to another tab — and it lands even while the Mac is asleep.
- **Run Overlord.** Approve or dismiss a proposal, clear an escalation, fire a rule at a tab. A new escalation rings the doorbell.
- **"Agent finished" now means the agent finished.** An open question was arriving under the one phrase that means the opposite.

### Codex tabs

Codex support was half-finished. It isn't now.

- **A Codex tab keeps reporting to maiTerm after a restart,** instead of going quiet until you reload it.
- **Codex sessions can be forked** from the bridge picker — new, so try it before you lean on it.
- **An approval reaches your phone only while it's really on screen.** Codex settles most of them itself, so the cards were often for approvals long gone.

### Speed

- **A window of background agents costs a fraction of what it did.** Only changed rows are redrawn, tabs you can't see aren't drawn at all, and saving scrollback no longer stalls your typing.

### Fixes

- **SSH tunnels come back on their own.** One display sleep used to take every remote tab down and leave them there.
- **A chat reply can't land in a bare shell** when the agent behind the tab has quietly died.
- **Terminals no longer come back blank after the screens sleep.**
- **Dragging a tab won't split a pane by accident.** Drag-to-split is opt-in now, under Tabs → Dragging; `Cmd+D` still splits.

## v2.1.0

Overlord gets the controls a week of running it made obvious, and maiTerm gets a new face. The two most serious fixes here are both things you would only have noticed as the app going quiet: SSH connections that outlived the app, and a save guard that could latch shut and stop maiTerm writing anything at all.

### Overlord — take a tab off the board, and fire a rule by hand

- **Exempt a tab, or a whole workspace.** Some tabs should not be supervised — a scratch session, a demo window, something you are driving yourself — and the only lever for that used to be switching Overlord off for the entire window. A tab can now be exempted from its context menu, or a whole workspace from an eye-off button in the sidebar that stays visible while the exemption is on, since an exemption you can't see is one you forget you set. Exempt means the engine cannot see it at all: no rule, no proposal, no fleet card, no Trigger menu, no bolt in the composer, and the supervisor agent's own tools refuse to touch it. **It also releases what the engine was already holding** — a sequence mid-flight, an outstanding directive still reading the tab's transcript and forwarding replies, a queued proposal — because you reach for "exempt" exactly while one of those is happening, and until now the exemption was silently false for minutes afterwards. Task rows stay on the board: exemption is about supervision, not about the work. The flag rides with the tab through reload, duplicate, split and window duplication.
- **Trigger any rule at any tab, whatever its when-clause says.** Every fleet card now carries **Trigger ▾**, listing every rule that could fire at that tab — enabled ones first, disabled ones tagged `off` — and fires the one you choose. A rule pinned to a workspace stays pinned, because its steps belong there; only the *when* is set aside. The card also stops being one big button: **View** navigates, Trigger fires. And when a fire can't happen, the card you clicked says why, rather than a note at the top of a grid that doesn't say which card it means.
- **The same menu from the tab you're in.** With Overlord on, the composer bar grows a bolt — beside the collapsed handle, and in the actions row when open — so you can fire a rule at the tab in front of you without going to the deck. A tab that has never hosted an agent doesn't get one, so a plain shell never sprouts a button that types into bash.
- **Fleet sorting, and parked workspaces are out of the grid.** Sort by **peak context** (the original most-in-need order) or by **latest activity**. Tabs inside a suspended workspace no longer get a card each — a dozen rows describing agents nobody expects to be running — and the fleet bar counts them so you can see where they went. A tab suspended on its own inside a live workspace is still shown.
- **The checkpoint rule asks for code comments and tasks too,** alongside docs and memory. Comments are the one record that lives next to the code, and the one an agent about to compact is most likely to have left stale; the task board is maiTerm's own state now, so it belongs in the same sweep. A copy you have edited yourself keeps your wording.
- **Manual fires got their edges filed off.** A rule you had added but not yet written appeared in every Trigger menu in the window, and firing it pressed a bare Enter at the agent — submitting whatever was half-typed there. A tab sitting at a permission prompt looks ready, so firing at it used to hold that tab's slot for the full five-minute wait typing nothing; it now refuses up front and says so. And the Trigger and bolt menus can be closed from the buttons that opened them.

### A new mark

The app icon is a constellation now — eight nodes around a dominant core, four active and four idle — and it is drawn by a script rather than traced from a picture, so every size is a re-render rather than a resample. Active and idle are told apart by size, not colour, because macOS renders this icon in six appearances and four of them discard colour outright. It replaces the old "m" everywhere it appeared: the macOS icon, the Windows and Linux tiles, both favicons, and the website.

In the sidebar the "m" gives way to the full **maiTerm** wordmark, generated from IBM Plex Mono rather than being a hand-made image nobody could reproduce, and the titlebar logo is gone. The emblem deliberately isn't used small — at 20px the mesh collapses to specks — so it stays where it is large.

### The mesh keeps up with a rename

Renaming a tab in a mesh workspace left the agents themselves out of date. The roster followed the new name immediately, but what the agents had been *told* did not: the renamed agent kept calling itself by the name in its opener, and any peer addressing it by that name got a hard "No peer named" error. A rename now reaches the mesh — the agent is told its new name once, and the name it used to have keeps resolving until another tab actually claims it, so no message is lost to a name that was correct five minutes ago.

### maiLink asks maiTerm which models exist

The phone was choosing from a model list compiled into the app, which meant a new Claude model needed a new phone build. maiTerm serves the list now. In the same pass, a Fable session was showing its context against a 200k gauge when the window is actually 1M.

### Fixes

- **maiTerm stops leaving its SSH connections running after it closes.** Every reverse connection maiTerm opened to a remote server outlived the app — ten of them were still running on this machine, none belonging to the app that was open, two of them to the same server. Each one kept holding the network port it was given, so the next launch found its own leftovers in the way and moved to a different port, over and over: one server drifted through six ports in a week. Agents on that server then found maiTerm at the address they were told about only until the next drift, and quietly lost their tools with no sign that anything had changed. The cause was a single setting inherited from your own SSH config that makes a connection put itself into the background, so maiTerm was watching a process that had already stepped aside — it thought every connection it owned was already gone. It now keeps hold of the real one, and clears out anything a crash left behind when it starts. Two narrower leaks went with it: a connection that authenticated too slowly was abandoned while still running, and the startup cleanup could have reached across and killed a *live* second copy of maiTerm's connections rather than only the abandoned ones.
- **The app can no longer latch into refusing to save.** maiTerm checks whether something else has written its state file before saving over it. That check had no way back out — the reference point it compares against only refreshes after a save that succeeds — so once it tripped, every save for the rest of the session was refused. In the incident that found it: twenty minutes with nothing persisted, 373 conflict files and about a gigabyte on disk. To use, that reads as a dead app, because clicking **+** or a tab button runs a command that writes state, the command fails, and the click does nothing; only the terminal, which saves nothing, still worked. The cause turned out to be maiTerm racing *itself* — state is written from 78 places with no lock, and two overlapping saves left the reference point permanently behind the file, while a shared temporary filename explains the "Failed to rename temp file" warnings going back to June. The write is now serialized and each process uses its own temp file, so the collision doesn't happen in the first place; a file that genuinely is displaced is snapshotted before anything overwrites it, rather than resting on a backup that is a second from being rewritten; and the warning gets through even if you have notifications switched off, because the only signal for losing state should not itself be silenceable.
- **No more white window after waking the screen or unlocking.** WebKit throws away the page's layers while a window is hidden and rebuilds them on wake, and until the first frame arrived the window showed its default white. Windows are now painted in the theme's own background at the native layer, so the gap is invisible.
- **Tabs come up while the screens are asleep.** A terminal waited for the display to paint a frame before starting its shell, and macOS never paints one for a hidden window — so a tab created from your phone while the Mac slept sat there with no shell until you unlocked it, and restarting the app during sleep crawled through every tab's five-second timeout without starting any of them. Nothing waits on the display any more.
- **The sidebar fits again.** The wordmark, the version badge and the collapse chevron were being clipped at the narrowest sidebar width. The wordmark is smaller, and the width limits it had forced wider have gone back to where they were.

## v2.0.0

Two new systems, and the end of a step you have had to run in every agent tab since maiTerm had agents. Nothing here breaks an existing setup — a 1.25 install updates into this and carries on.

### maiTerm Tasks — one list, shared with your agents

Agents kept private to-do lists. You could watch one scroll past in a terminal, and that was the whole relationship: no way to add an item, correct one, or see across a window what was actually in flight. maiTerm now owns that state, and both sides read and write the same list.

- **Tasks belong to the project, not to a session.** They hang off the workspace, so they outlive a tab reload, a window move, and the agent that wrote them. Six lanes — **Backlog**, **To do**, **In progress**, **Blocked**, **Review**, **Done** — and *Backlog* finally means what it says. It used to be the default status for everything new, which made it an inbox wearing the wrong name, and anything left there long enough aged into a "stale task" nag; a backlog that generates interruptions is the opposite of a backlog. It is now a parking lot for next month and future ideas, exempt from all of that, and new work starts in **To do**.
- **Workstreams.** One tab is routinely asked to do two unrelated things, and all of that work used to flatten into a single list. A workstream is a named job inside a project — "Auth refactor", "DB migration" — and agents name theirs as they go, so parallel jobs stay legible instead of interleaving.
- **A task panel, `Cmd+Shift+E`.** The same dock as notes, per tab, drag to resize. This tab's work first and then the rest of the project, because the panel should answer "what am I doing here" before "what is going on overall"; finished tasks collapse behind a count. Add, retitle, reassign, annotate, park, hand a row back to the agent or delete it — and the agent sees every one of those edits through the same tools it writes with. This is what makes the system two-way: until now task state was something you could only watch.
- **Agents pick it up on their own.** Every agent tab is told about the list when its session starts, resumes, forks or compacts — including "if you already have a list for this project, move it here", so an agent already mid-project becomes visible rather than only its next job. An agent may mark a task done; only a human removes one, because an agent tidying away work it did not understand is unrecoverable.
- **Archiving a tab archives its work with it,** and restoring the tab brings the rows back.

On by default. Switch it off in **Preferences** and agents are never told about any of it.

### Overlord — a supervisor for a window full of agents

With a dozen agents running, what you lose is not any single answer — it is track. Which tab is about to hit a compaction wall, which one has been sitting at a permission prompt for twenty minutes, which one quietly stopped being connected to maiTerm at all. Overlord watches all of them, per window, and acts on rules you write.

- **Rules, evaluated mechanically.** A rule is a condition and a sequence: *when context reaches 55%, tell the agent to update its docs, then to prepare for compaction, then `/compact`* — waiting for each step to genuinely land before sending the next. No model sits in that loop, so it is predictable and costs nothing to run. Four rules ship: checkpoint before compaction, review after a commit, re-bind an agent that has lost its connection to maiTerm, and keep a task list.
- **It asks before it types.** Overlord types with your authority, so **propose mode** is on out of the box — every directive is held as a proposal for you to approve, showing the exact words it would send. The guards that decide whether a rule may fire at all are human-only and cannot be edited by an agent, and your own keystrokes abort a sequence already in progress.
- **An operations deck, not a task board.** **Triage** is one severity-ordered queue of everything wanting a person — proposals, escalations, permission prompts, context pressure, stale work, unready tabs — instead of six stacked lists. **Fleet** is a card per agent tab: context ring, live state, how long since its last turn, what it is working on, and any sequence in flight with step progress. **Board** is the task board, indexed by workstream, with cards dragged between lanes. **Ledger** is a verbatim record of every directive sent and what came back. The deck derives its colours from whichever theme you are running, so all ten get a coherent instrument panel rather than a hardcoded palette, and it goes still under reduced-motion.
- **A supervisor agent, too.** Give a window an Overlord workspace and its agent receives the ruleset as standing doctrine plus tools of its own: pull the escalation queue, drive another tab, answer a prompt a tab is stuck at, propose rule changes for you to approve or reject. It can reach tabs that are suspended, archived, or on the far end of an SSH connection, and put a finished one away.

Off until you switch it on, in **Preferences**.

### No more `/maiterm init`

Every agent tab began with the same chore: type `/maiterm init` so maiTerm knew which tab the agent was sitting in. That was never a design choice — it was the only route the information had. An agent's tool calls carried nothing identifying, so the tab id was printed into the model's context and the model typed it back out. Identity was being transported by an LLM.

What that cost you was every restart. Restoring a window left each resumed tab uninitialized, because a resumed agent takes no turn until you type something — so nothing could announce itself, however correct the restore had been. Until you noticed and re-ran init, that tab's agent had no maiTerm tools, no hooks, and was invisible to maiLink and the mesh.

A tab now names itself on every request its agent makes, and the session is linked the moment the agent process starts. Restarts, resumes, forks and compactions all come back bound with nothing typed by anyone. `/maiterm init` remains as a repair tool for when identity is genuinely wrong — and agents are now told to stop spending their opening turn on it.

- **The SSH export no longer lands in your agent's chat.** Running `/maiterm init` on an SSH tab could type `export MAITERM_TAB_ID=…` into the conversation instead of into the shell. Pressing Enter is what triggered it, and the guard written to prevent exactly this is consulted at the one moment it is guaranteed blind — a tab whose agent has gone quiet is a tab whose session mapping is missing, which is *why* you were re-initing. In one log it fired 7 times against 438 injections. Identity now travels inside the `ssh` command maiTerm builds, so a session maiTerm started needs nothing typed into it at all, and each tab gets its own id even where several tabs share one remote account.

### Send an agent's files to your phone

An agent can now hand you files directly: they arrive in that tab's chat on the phone and in a cross-chat **Files** list. Any kind of file, not just images — images and video play in place, everything else downloads. SSH tabs are ordinary here, using the tunnel that is already up; only a tab whose tunnel is down fails, and it says so. A file's bytes are copied at the moment it is sent, so rewriting or truncating it afterwards cannot retroactively change what you were already given.

### Fixes

- **An agent coming back to a Mattermost thread is no longer re-sent the whole thing.** Because a finished thread is released rather than camped on, an `@mention` bringing the agent back is now the normal case — and every one of those returns replayed the entire thread into its session and re-downloaded every screenshot in it, for a conversation it had read twenty minutes earlier. A released thread now leaves a record of how far the agent got, so coming back delivers only what's new. If the agent has genuinely lost the earlier context in the meantime, it's told to pull the full thread back in one call rather than guess or ask anyone to repeat themselves. The limit on threads a tab can hold at once goes from 3 to 6 in the same breath, since the backlog it was there to prevent is gone.
- **Two computers can use the same remote server without knocking each other offline.** maiTerm sets itself up on a host by writing into that account's Claude configuration — and it wrote its own connection details in, so whichever machine connected most recently owned the account and every agent belonging to the other one silently lost its tools and its hooks. It didn't need a second person: a laptop and a desktop, or your own dev and release builds, were enough. Nothing announced it; the tab looked connected and the agent just stopped being able to reach maiTerm. The shared files no longer name a particular maiTerm at all — each agent works out which one to talk to from its own terminal session, so every machine writes the same thing and there is nothing left to fight over. maiTerm also asks for a fixed connection on each host rather than taking whatever it is given — though where you use several accounts on the *same* server, those accounts still have to take turns, so the number can move between launches. A tab that had been told the old number is now corrected the moment its connection is up, instead of spending the session unable to reach maiTerm at all. **One thing to know:** a remote shell that maiTerm didn't set up itself — one you started inside `tmux`, or after `su`, or by typing `ssh` in another window — can no longer reach maiTerm at all, where before it would reach *some* maiTerm, often the wrong one. Running `source ~/.aiterm` in that shell fixes it, and `claude mcp list` now says plainly what's missing.
- **Reloading a tab with auto-resume switched off no longer re-arms it.** Turning auto-resume off on a tab and then reloading it used to switch it back on and run the command anyway — and leave it armed for every future restart. On two tabs here that meant reopening a public tunnel and launching an agent with permission checks disabled, neither of which anyone asked for. A reload now respects the setting: the command stays saved and stays off until you turn it back on.
- **Reloading a tab no longer quietly strips what it was.** `Cmd+Shift+R` rebuilds a tab under a new identity, and only a short hand-picked list of its settings came across — so a reload could leave you with a chat handler that no longer picks up `@mentions`, a tab the mesh and maiLink could no longer see, a thread it was working that nobody was reading any more, a lost composer draft, or auto-resume switched back on after you had deliberately turned it off. None of it announced itself: the tab looked healthy and its tools still worked. A reloaded tab now comes back as itself — everything it was carrying moves to the replacement, apart from what is genuinely new about it (its terminal and the buffer just captured from it). Duplicating a tab is unchanged: a copy still deliberately does *not* inherit the channels the original monitors or the threads it is working, or two agents would answer every message.
- **A tab with auto-resume no longer forgets which remote directory it was in.** Tabs were coming back in the remote home directory instead of the project they had been working in. Arming auto-resume samples the tab and writes down what it sees, and when the remote shell had not yet reported a directory, "don't know" was written straight over the path already saved. The damage then compounded on its own: with no directory recorded the next connection landed in the remote home, which was duly observed and saved as the tab's real location. Not knowing where a tab is now leaves alone what was already known. (Pinned tabs skip this path entirely, which is how the cause was found — on one host every unpinned tab had lost its path and the single pinned one still had it.)
- **The context gauge no longer reads nearly-full right after a compaction.** maiTerm measures context from the session transcript, and between a compaction and the session's next reply the newest usage figure was still the one from *before* the compaction — so a tab that had just compacted down to a few percent showed as almost full. It now reads the compaction's own result. A related misreading: Claude Code writes a placeholder record for `API Error:` responses whose model field is the literal `<synthetic>`, and taking that for a model name meant falling back to a 200k window — a tab holding 153,715 tokens of a 1M context read as 77% full rather than 15%. Both matter beyond the gauge, because that is the number Overlord's checkpoint rule reads before deciding to spend a tab's whole context compacting it.
- **A tab's Close button could be cut off.** On a narrow tab the button strip was allowed to shrink while the buttons inside it were not, so the last one was clipped away: Close was invisible and unclickable, and hovering where it should have been highlighted Duplicate instead. Most visible on suspended tabs, which lose their title and so fall back to the narrower width.
- **Closing a tab in its first moment no longer leaves an orphaned shell behind.** A pane torn down during the ~100ms a terminal spends setting itself up still went on to start a shell — one with no pane, no tab and no owner, holding file handles nothing would ever release. maiTerm has run out of file handles once before, at 68 tabs.
- **The mesh drawer puts its actions where you use them.** Stage, re-check and disable moved out from under the graph and two scrolling panels into a toolbar directly below the header. Past six agents the graph drops its node labels rather than colliding them and gives the space back to a wider ring. Hovers across the mesh, task and Overlord surfaces now use maiTerm's own tooltip instead of the operating system's slow unstyled one.

## v1.25.4

- **Fix a question with tick-boxes and a free-text answer not submitting from the phone.** An `AskUserQuestion` offering both multiple selections *and* **Other** could be answered but never submitted — the form sat open on the desktop with your answer complete inside it, the box ticked and your text in place, until someone escaped it. The keystrokes maiLink used to leave the free-text row were both being swallowed by the text input, so it never got out of the row to reach the form's Submit. It now leaves the way you would: down to the form's own Submit button, then Enter.
- **A Mattermost thread can hand an agent any kind of file, not just screenshots.** Attachments were checked against an image allowlist, so a PDF, a markdown spec, or a Word document dropped on a thread was turned away with "not a viewable image; ask a human to describe it" and never reached the agent at all. Every attachment is now staged for the agent to open, with a note on how to read that particular kind — directly for images, PDFs and text, by extracting the text for Office documents, or with shell tools for anything else. The per-file limit is also raised from 10 MB to 20 MB, matching what the agent can already send back.

## v1.25.3

- **Selecting text with the mouse keeps up with the cursor again.** Dragging a selection across a busy pane fell seconds behind and then snapped into place once you let go. Every mouse move asked the terminal for a full repaint, and at 60–120 moves a second those queued up faster than the renderer could drain them — the backend was never the bottleneck, it answers in well under a millisecond. Updates are now coalesced to what the renderer can actually absorb, and the final cursor position always lands. Two related drag fixes came out of it: dragging past the edge and flicking to the *opposite* edge now reverses the auto-scroll instead of continuing the wrong way, and re-entering the viewport mid-drag no longer leaves the highlight stretched to the edge row.
- **Fix a free-text answer to an agent's question being thrown away.** Typing your own answer under **Other** from the phone could fail to submit — and the agent would carry on as though you'd picked a different option, with what you wrote gone. Claude Code's selector treats one particular digit as "discard this question and just chat", and a stray digit in your own text could hit it. maiLink now answers a given question once and only once; if that attempt doesn't take, it sends your words as an ordinary message instead of retrying blind, because a retry starts from an unknown row and can record you as having said something you didn't.
- **A finished Mattermost thread lets go of its slot.** An agent used to stay bound to a thread while waiting for a human to confirm the fix — which can take hours — and a tab only has three slots, so completed work backed up every new report behind it. The agent now posts its resolution and releases in one step, staying bound only while it's genuinely working, waiting on a question it asked, or unable to be summoned back. That last case is the safeguard: releasing is only safe where an `@mention` can bring it back, so a thread bound by permalink in a channel the tab doesn't monitor is held rather than let go.
- **Fix two queued Mattermost summons colliding.** When several threads were waiting and slots freed up at once, two messages were typed into the same tab back-to-back and only the second survived — the first was gone for good, its place in the queue already advanced. Deliveries to a tab are now spaced out, with the rest held until the next pass.
- **Agent Bridge is now on the tab's right-click menu,** next to chat monitoring, instead of only inside the terminal's own context menu. Bridging a background agent no longer means switching to its tab first.
- **A suspended workspace stays suspended across a restart.** Quitting with a suspended workspace in front of you brought it back on the next launch and woke every terminal that had been running in it, discarding the suspend. Relatedly, the active-workspace pointer now reaches disk the moment it changes rather than waiting for some later save, and a suspended workspace no longer triggers a "Mesh readiness" dialog over the resume list at launch, listing no members.
- **Quitting no longer looks like a crash.** A quit issued by another application — which is how the local deploy script restarts maiTerm — bypassed the shutdown path entirely, so the final state flush never ran and the next launch reported the previous run as having crashed.

## v1.25.2

- **Fix maiLink going silent while your phone is in your pocket.** A connected phone suppressed the push doorbell, on the assumption that a phone receiving events live doesn't need one — but nothing checked that the connection was still alive. An iOS app suspended in a pocket leaves the socket looking perfectly established, so the desktop kept believing the phone was watching and swallowed every notification meant for it, including an agent finishing a long job — exactly the away-from-your-desk case the doorbell exists for. The connection is now heartbeated, with the first ping sent the moment the phone connects (the one instant it's provably awake), and a phone that stops answering is dropped back to push coverage within seconds.
- **Fix the SSH environment export appearing late, or not at all.** Connecting to a host and waiting did nothing; the export only appeared once you started typing. Detection of the `ssh` you typed was answering from a process-list cache built for a once-a-second poll — if your login landed inside its 800ms window, maiTerm concluded there was no SSH session and nothing ever retried. Every SSH transition now checks fresh. The same staleness in reverse left a tab bridged to a host you'd already logged out of, so hopping to a *second* host from one tab was silently skipped; the tab now notices the host changed and re-bridges.
- **Fix the export being typed into a running agent's session.** On a maiTerm restart, the `MAITERM_*` export could land as literal text inside a resumed Claude session instead of its shell, because two bridge attempts raced and one wrote to a terminal the agent had meanwhile taken over. Bridge setup now joins an in-flight attempt instead of reporting success early, and injection is skipped when the tab already has a live agent. Sessions running inside `tmux` — which never inherited the environment in the first place, and need the export most — still receive it.
- **An agent whose tab identity was guessed can no longer speak as that tab.** After an app restart, a reconnecting bridged agent's identity is inferred, and an MCP call carries nothing that proves who's calling — so a wrong guess is structurally possible. One landed on a tab in an unrelated 16-agent mesh, and the agent was handed that workspace's peer roster as though it were its own; the next step would have been sending a message into a stranger's session under another tab's name. Tools that only *read* still work on an inferred identity, but anything that leaves the tab now refuses and names the fix (`/maiterm init`, or passing an explicit tab).
- **maiLink tells you when the phone is being turned away.** A device whose token had been rotated or had expired got a bare rejection the desktop never logged — a phone stuck on an empty inbox, and a desktop log that looked identical to genuinely having no chats. Rejections are now logged with who was asking and how to fix it (re-pair). **Last seen** also means it: it previously advanced only at pairing, so a phone that had been talking to the desktop all morning could read as two days gone.

## v1.25.1

- **maiLink shows the goal an agent is being held to.** A `/goal` installs a session-scoped check: the agent can't end its turn until a judge decides the condition holds, and each attempt that falls short sends it back with a written account of what's still missing. The phone now shows that condition, how many attempts it has taken, and the judge's latest verdict — the best available answer to "is it going to finish, and what's left" — plus each verdict as its own row in the transcript, so the "not yet, because…" rulings read as a progress log. SSH sessions get it too.
- **Fix a Mattermost reply answering a question you were in the middle of answering.** A thread message arriving while the agent was showing a multiple-choice question or a permission prompt was typed straight into it — picking an option for you and disappearing, with both your choice and the message lost. The thread watcher now waits while a prompt is open and delivers the message once you've answered.
- **Fix the tab's chat-thread count going stale.** The `@` badge showed a startup snapshot, so a tab could read "2 connected" while actually holding three threads and refusing further summons. It now follows every binding the backend makes or releases. Held summons also say *why* — at capacity, no session, or no terminal — instead of a blanket "busy/offline", since a capacity hold only clears when someone closes a thread. The full binding lifecycle is logged, so "why is this tab full?" is answerable.
- **Fix comms preference fields losing an edit.** Typing into **Authorized users**, **Pickup users** or **Instructions** and then closing Preferences discarded the change — those three fields saved only on blur, and closing the window tore it down before the save landed. They now save as you type.
- **Delegated Mattermost work is held to the same authority as in-tab work.** When a dispatcher hands a thread to a peer agent or a subagent, the sender's authority is now relayed word-for-word from the single source of truth, instead of a summary that had drifted permissive — a support-tier request could be read as "go ahead and change it" once delegated, while the same request worked in-tab would have stopped for a go-ahead.

## v1.25.0

- **maiLink — see what your agent is actually doing, not just what it said.** The phone gains three live views into a session that previously stopped at the chat transcript:
  - **The task board.** Claude Code's task list — the strip above the prompt — now mirrors to the phone and updates as tasks are checked off, so you can watch progress on a long job without reading every message. SSH sessions mirror their remote board too. (A board that fully completes deletes itself, which reads on the phone as the work being done.)
  - **Background shells.** A roster of what the session is running in the background, with a **Stop** button per shell. Liveness is confirmed against the operating system rather than trusted from the transcript — nothing is written when a background process exits, so a transcript-only view would have offered Stop buttons for processes that died long ago.
  - **Agent-to-agent messages.** Traffic between bridged and meshed agents now renders as its own kind of turn — who it came from, which topic, and the peer's actual words — instead of being dropped from the transcript or buried as an unreadable tool call.
- **Start a new conversation from the phone.** A tab can now spawn a sibling session next to it in one tap: same host, same directory, fresh agent, no shared history. Useful when the current thread has drifted and you want a clean start without walking back to your desk.
- **Messages you send while the agent is busy no longer vanish.** A message typed mid-turn is queued by Claude Code, which writes no transcript entry for it — so it was invisible in maiLink, and the phone's delivery indicator never settled. Queued messages now appear in the thread, the phone can see what's still waiting, and a message that hasn't been picked up yet can be **cancelled**.
- **Fix sending to a tab whose agent had exited typing into the shell.** The message was injected at a bare `bash` prompt, which then *ran* it as a command. maiTerm now wakes the target first — choosing between initializing a live agent and resuming a dead one based on whether the agent process is actually alive — and a refusal is reported plainly instead of becoming a shell command. Per-tab **Initialize** now exists for any tab, not just meshed ones.
- **Fix consecutive phone messages merging into one.** Sending a message, tapping Stop, then sending another produced a single run-on turn. Cancelling a turn makes Claude Code restore the cancelled prompt into the input, and the next message landed on top of it — the composer is now cleared once the restore is observed to have happened, and only when the interrupt genuinely stopped a running turn, so a draft you're typing at the desktop is never wiped.
- **Opus 5 sessions show their true 1M context.** The model name in the transcript carries no 1M marker, so a 1M session was measured against a 200k limit — a full context gauge and no warning before a surprise compaction. Recognized explicitly now, with a backstop that promotes any session already past 200k.
- **Mattermost: agents can start a thread, not just answer one.** An agent can now open a new thread in a channel it monitors — an incident it found, a heads-up, a question it needs a human to answer — and replies come back to it without anyone having to @mention a bot they didn't summon. Support-tier authority is clarified to read-vs-change: investigating, explaining, reproducing and answering are free, while anything that changes code, data, config or scope needs an authorized user's go-ahead.
- **Mattermost: an agent acknowledges a thread before working it.** Picking up a report and going quiet for ten minutes left the humans who handed it over unsure anyone had taken it. An agent now replies immediately with what it understands the ask to be, so a misread surfaces at the start instead of after the wrong fix.
- **Mattermost: a screenshot posted with no caption is no longer lost.** An attachment-only reply has an empty message body, which the thread watcher skipped as noise — and the cursor moved past it, so the images were gone for good.

## v1.24.2

- **Copy an editor tab's file path from its right-click menu.** Right-clicking an editor tab now offers **Copy Full Path** — the real remote path for a file opened over SSH, the local path otherwise. SSH files also get **Copy Local Copy Path**: because opening a remote file reads its bytes straight into the editor and cleans up the transfer temp, there was previously no local file to point tooling at. maiTerm now re-materializes the current remote-saved file on demand at a stable per-file location and copies that path — so repeat clicks reuse the same file and same-named files from different hosts don't collide.

## v1.24.1

- **Mesh topics no longer pile up forever.** The topic registry only ever grew — a busy mesh had accumulated 75 topics, most of them long-finished or abandoned. Topics now age out on their own: one left open with no activity for 7 days quietly completes, and a completed topic is removed 48 hours later. The Topics panel in the cockpit also gains manual control — an **×** to delete a single topic and a **Clear done** button to sweep out the finished ones.
- **Fix SSH features silently going dead when several tabs share one host.** With more than one tab bridged to the same server — the normal state right after a restart — maiTerm kept only the last tab's registration, so everything keyed to that connection (Mattermost attachment staging, sending images to a remote agent from your phone) quietly behaved as though there were no bridge at all for every other tab. Registrations for a host are now merged rather than overwritten, and a staging attempt that finds no bridge warns instead of failing silently.
- **Fix a restart opening a redundant tunnel for every tab on the same host.** Re-bridging dozens of tabs at once had each of them racing to create its own tunnel to the same server. Connections to a given host now establish once and are reused by the rest — and reuse is confirmed by asking the connection itself whether it's alive, rather than assuming it's dead because a helper process has exited.
- **Fix a remote agent announcing itself as the wrong tab.** On a host where several maiTerm tabs connect to the *same* remote account, an agent started in a shell without maiTerm's environment (inside `tmux`, or after `su`) could pick up whichever tab connected most recently and register as that one — quietly rotating a live session onto an unrelated tab. Because all tabs on a host share a single connection, such an agent genuinely can't be told apart, so maiTerm now fails closed: the shared fallback file is written only when one tab is bridged to that host, and otherwise the agent shows a visible "needs init" rather than binding to the wrong tab.
- **Mattermost resolutions put the ask where you'll see it.** Agents were posting the summary, then the technical details, and only then "please verify" — leaving the actual request buried under a wall of developer detail. The call to action now sits at the end of the summary, and technical details always come last.

## v1.24.0

- **maiLink — manage your tabs and workspaces from the phone, not just chat with them.** The phone app gains the tab-lifecycle actions you'd otherwise have to walk back to your desk for:
  - **Rename a tab.** The new name persists, survives a resume, and appears live on every desktop window's tab strip.
  - **Close, archive, and restore.** Archive a tab to tuck it away recoverably, restore it later (it respawns and resumes its agent), or close it outright. A new archived list shows what you've tucked away across all workspaces.
  - **Wake a suspended workspace.** The phone could see a suspended workspace's tabs but tapping Initialize dead-ended, because a suspended workspace has no terminals running. Suspended tabs now show a **Resume workspace** control instead, which respawns exactly the tabs that were live when you suspended and re-initializes their agents.
  - **Mesh workspaces, with one-tap Initialize-all.** Mesh workspaces are now badged in the inbox, and a single tap readies every member — each one triaged individually, so already-running agents are simply registered, exited ones are resumed, and live members are left alone.
- **maiLink is dramatically faster on big sessions and large tab counts.** Opening a thread could take 10–25 seconds, and the app got slower the longer maiTerm ran. Several independent causes, all fixed:
  - Reading a conversation pulled in the *entire* session log — 155 MB on real machines — just to show the last few dozen turns; it now reads only the tail it needs.
  - The scrollback database walked every tab's full buffer to answer what looked like a trivial "when was this updated?" query, on every chat-list *and* every thread open. A covering index now answers it without touching the buffers, and metadata reads no longer queue behind buffer saves.
  - maiTerm's own background loops rebuilt the complete chat list every couple of seconds — phone connected or not — starving genuine requests. They now work from lightweight in-memory summaries, and per-tab conversation facts are cached and only re-read when a transcript actually changes.
- **maiLink shows the agent's reasoning effort** (low/medium/high/xhigh/max) alongside the model and context gauge, for Claude agents that report it.
- **Fix a live, working agent showing as "dormant" on the phone.** After a mesh or SSH resume, a fully running agent could be stuck reporting dormant forever — with an Initialize banner sitting over its live output. Two fixes: session registration no longer lets one tab claim a sibling tab's startup event (the root cause), and a tab with a live terminal that's actively producing output now corrects itself to "active" regardless.
- **Fix the phone's stop button leaving a tab stuck on "Working".** Interrupting a turn from the phone stopped the agent but left the tab latched as active indefinitely, because Claude Code doesn't signal a turn ending on a user interrupt. The interrupt now settles the tab to idle itself — and self-corrects if the interrupt didn't actually land.
- **Mattermost threads: send and receive screenshots.** Image attachments on a thread message are now staged where the agent can actually open and read them — including for agents running on a remote host over SSH — so a screenshot of the bug reaches the agent instead of being invisible to it. The agent can attach images to its own replies too, for before/after or visual proof of a fix.
- **Mattermost: editing a message no longer re-opens a resolved thread.** Editing the original report of a just-closed thread re-served it as if it were brand new, and the whole thread got picked up again as fresh work. Edits can no longer summon.
- **Mattermost: a mention the bot already answered no longer re-summons.** Confirming a fix could race the channel scan and re-bind the thread it had just closed — a zombie binding that consumed one of the tab's three thread slots and caused later, legitimate summons to draw spurious "at capacity" replies.
- **Mesh initialization now waits for each agent to settle instead of guessing.** Sending the readiness command to a tab sitting at Claude Code's "restore as is / compact first" resume dialog answered *the dialog* and swallowed the command, leaving the row to time out. maiTerm now answers any startup dialog first, waits for the terminal to go quiet, then delivers the command exactly once — and the response window starts when it's actually delivered, so a long compaction no longer reads as a failure.
- **Fix duplicated tabs cross-rendering a single conversation.** Two tabs sharing one session ID (from a duplicate or reload) could show each other's conversation in maiLink, and with auto-resume on, both could resume the same session — two live agents appending to one history. maiLink now renders a contested session only for the tab that actually hosted it last, and an auto-resume of a contested session branches into a fresh session instead: both tabs keep the full conversation and diverge cleanly from there.
- **Preferences: the Authorized and Pickup user fields use a two-column layout,** matching the rest of the Integrations pane instead of stacking a full-width text box under the description.

## v1.23.0

- **maiTerm can now watch your Mattermost channels and pick up threads on demand.** Building on v1.22.0's `/maiterm resolve`, you no longer have to paste a permalink for every bug report. Right-click a tab → **Enable chat monitoring…**, choose which channels to watch (the picker lists the channels your bot is a member of, grouped by team), and that tab becomes a dispatcher: whenever someone `@mentions` the bot in a thread, maiTerm binds that thread to the tab and hands the agent the request with the full conversation — automatically.
  - **One tab, several threads.** A monitoring tab works up to three threads at once; further summons queue — as they also do while it's busy or offline — with a one-time "at capacity" reply posted to the thread and a notification to you. The tab's `@` indicator is dim while idle and turns green with a count once threads are bound.
  - **A new "pickup" permission tier.** Preferences → Integrations gains **Pickup users** — usernames allowed to summon the bot without carrying full operator authority. Their thread work is treated as investigate-and-report; authorized operators still carry your full authority, and an unauthorized summon simply notifies you.
  - **Hand work to the right agent in a mesh.** If the monitoring tab is part of a mesh workspace, it can route an investigation to the peer whose purpose and working directory match the issue — staying the dispatcher on the thread while the right agent does the work, with the sender's authority relayed verbatim.

## v1.22.0

- **Work a Mattermost support thread to resolution from a maiTerm tab — the new `/maiterm resolve` integration.** Point an agent at a Mattermost thread (paste the message permalink) and it binds that tab to the thread: it reads the whole conversation as a bug report, investigates and fixes the issue in the tab's repository, and posts the resolution back to the thread — without you leaving maiTerm. Configure the bot once in **Preferences → Integrations** (Mattermost server URL + bot token); a bound tab shows a green `@` indicator you can right-click to manage.
  - **You stay in control of what the agent can act on.** Only messages that `@mention` the bot are delivered into the session, and each one is tagged by the sender's authority: an authorized operator's message carries full authority, while support staff and other channel members are treated as information and requests only — the agent won't take destructive or scope-expanding actions on their say-so, it relays those to you instead. Authorized usernames are managed in Preferences → Integrations.
  - **Operator kill switch.** End a thread binding yourself at any time from the tab's right-click menu — severing it never depends on the agent cooperating, and it posts nothing to the thread.
  - **Configurable response style.** A free-text "Response Instructions" field lets you set how the agent communicates on threads (tone, formatting, what to include) without touching its safety and authority rules.
  - **A fix stays open until a human confirms it.** Posting a resolution no longer auto-closes the thread — the agent asks support to test and confirm, keeps working if it's still broken, and only closes out on a human's confirmation.
  - **You're told when a reply can't be delivered.** If someone replies to a bound thread while its agent session isn't running, maiTerm raises a notification (deep-linking to the tab) instead of silently holding the message; the backlog is delivered when you resume the session.

## v1.21.0

- **maiLink — SSH-hosted Claude agents are now first-class in the phone app.**
  - **Real per-turn transcripts for remote Claude tabs.** A Claude agent running on a remote host over SSH used to appear in the phone inbox as a flat terminal-screen snapshot, because its conversation log lives on the remote machine. maiTerm now mirrors that remote log to your computer as the agent works — so SSH agents get the same streamed, per-turn conversation, context-window gauge, and last-turn view as local agents, with the terminal snapshot kept only as a fallback when the connection is unavailable.
  - **Send images to remote agents.** Attaching an image to a remote Claude tab used to fail as unsupported, because the image only existed on your computer. maiTerm now streams the image to the remote host before referencing it, so image sends to SSH agents work the same as local ones — all-or-nothing, so a failed transfer never leaves a half-filled prompt.
  - **Fix larger image batches failing with a generic error.** Sending several images — or a couple of large screenshots — at once could fail with only "Failed to send" and nothing injected, because the message endpoint capped the request body well below the size the images require. The limit is raised so realistic multi-image sends go through.
- **Pinned tabs always show the pin.** The pin glyph shared a single slot with a tab's status/type indicator, so a pinned terminal with any activity could hide its pin — several pinned tabs could show only one pin — while a pinned editor tab hid its file-type icon. The pin now shows alongside the indicator, so it stays visible.
- **Reloading a pinned tab keeps it pinned.** Cmd+Shift+R on a pinned tab produced an unpinned replacement; the reloaded tab now keeps its pin and its exact position in the pin cluster. (A plain duplicate is still intentionally unpinned — a copy is a new tab, not a replacement.)

## v1.20.6

- **Fix agents resuming with a phantom tab ID.** A resumed agent could come up greeted with a maiTerm tab ID that no longer exists — failing its session registration and falling into a recovery dance. Two long-standing gaps in how maiTerm manages its `SessionStart` hook in `~/.claude/settings.json` were to blame: re-installs appended identical duplicate hooks unbounded, and stale pre-rename hooks were never swept — so an old hook could echo a dead tab ID from a stale fallback file. maiTerm now keeps exactly one current copy of its hook, and the 30-second self-heal removes duplicates and outdated variants — while leaving a live dev/prod sibling instance's hook alone (both share the same settings file and would otherwise sweep each other forever).
- **Workspaces you suspend stay suspended across a restart.** With session restore set to "all", a workspace you explicitly suspended right before quitting (or installing an update) came back live on relaunch. An explicit suspension now survives a full restore; the only automatic wake left is a workspace whose terminals are genuinely still running after a reload.

## v1.20.5

- **The agent environment variables are now named `MAITERM_*` instead of `AITERM_*`.** The tab-ID and port variables injected into your shells — including the `export MAITERM_TAB_ID=…` line you see when connecting to an SSH host — carried the old `aiterm` name. They're renamed everywhere (local and remote shells, hooks, and the Codex shim) to match the maiTerm branding.
- **Fix the SSH env-var injection lagging behind your first keystrokes again.** On connecting to a remote host, the tab-ID/port export had crept back to landing at the prompt *after* the remote setup work kicked off, so a fast typist's first characters could race in front of it. The export now fires immediately once the tunnel is up — before any setup — restoring the snappy behavior.

## v1.20.4

- **Fix secondary windows coming back empty or with stale scrollback after an update or restart.** Two fixes: a window whose active workspace had been suspended now un-suspends and respawns its tabs on load instead of returning blank, and an update relaunch now flushes *every* window's terminal scrollback before restarting — previously only the window you triggered the update from was saved, so other windows lost their buffers.
- Older "limbo" terminal tabs — ones whose PTY had ended without going through a normal suspend — are now normalized to suspended, so they show a proper "suspended Xd ago" age and are counted correctly in diagnostics instead of as uninitialized.

## v1.20.3

- **Fix an SSH host spamming `export AITERM_TAB_ID=…` into your shell on nearly every command.** When connecting to a remote host whose bridge setup was slow, the setup kept timing out and getting retried on every prompt — and each retry re-injected the tab-ID/port export into your live shell. Two root causes fixed: the environment variables are now injected only once per session, and the stale-lockfile cleanup that ran during setup no longer hangs for 30 seconds on a dead reverse-tunnel port (a leftover port that accepts a connection but never answers), which was what left the bridge stuck retrying in the first place.
- **Fix a release occasionally showing no notes in the "What's New" window.** A release whose notes were written as a plain paragraph instead of a bulleted list rendered as an empty entry. The window now reads both formats.

## v1.20.2

- **Fix mesh messages showing the wrong sender.** In a mesh workspace, every `⟦MESH⟧ "Message from …"` line was labeled with the *recipient's* own role name instead of the sender's — so a message from one agent arrived looking like it came from you. The envelope now derives the sender's identity from the sending tab, making a mislabel structurally impossible.

## v1.20.1

- **Fix the UI freezing after opening a mesh workspace.** The readiness modal polls every ambiguous tab once a second to see whether its agent is still alive, and each poll ran a full process scan on the main thread — with dozens of tabs the app beach-balled, and restarting re-triggered it. The probe now runs off the main thread and one process sweep answers the whole poll tick instead of one per tab.
- **Fix "Too many open files" once you pass roughly 68 open terminals.** macOS starts a GUI app with a 256-descriptor limit and each terminal costs three, so new terminals failed to spawn — usually surfacing as "MCP Bridge Failed". maiTerm now raises the limit at startup, before any terminal can spawn.
- **Agent hooks repair themselves instead of failing on every event.** If something rewrites `~/.claude/settings.json` — the `claude` CLI, or an overlapping deploy leaving the previous instance's port behind — every hook fired at a dead port (`ECONNREFUSED`) until the next restart, losing session tracking and the state indicators. maiTerm now notices hook entries pointing at ports that are no longer live and repairs them within 30 seconds, including a stale reverse tunnel left behind by another machine's SSH bridge.
- **Fix the SSH bridge breaking your own `ssh` to the same host.** With `ControlMaster auto` in your SSH config, the bridge's long-lived tunnel took ownership of the shared connection socket, so your own `ssh <host>` was forced to multiplex over it and failed with "Session open refused by peer". Every bridge connection is now fully independent of that socket.
- Fix "Install MCP for Current User" and "Inject maiTerm Env Vars" running against your local machine when the tab's SSH session had already exited — which clobbered your local Claude config with the remote's settings. Both now check that `ssh` is still in the foreground and tell you instead of writing.
- In maiLink, a remote or pruned agent tab that falls back to a live terminal snapshot now renders as a preformatted, badged block instead of collapsing into one long overflowing line.

## v1.20.0

- **Resuming a workspace brings back exactly the agents that were running.** Suspending a workspace now remembers which tabs had a live terminal; resuming it respawns and auto-resumes just those — so a 20-tab workspace that had 3 agents running comes back with those 3 live (with a progress modal for larger resumes), instead of waking tabs you never started or leaving live ones dead.
- **maiLink — companion app refinements.**
  - **Transcripts now show up for remote and Codex agents.** SSH-hosted Claude tabs — whose transcript lives on the remote host — and Codex tabs were rendering blank in the phone inbox; both now fall back to the live session so you see the conversation. Codex conversations distill per-turn from Codex's own session log, with the model name and a context-window gauge, matching how Claude tabs already worked.
  - **Questions from your agents are answerable again, with the right timing.** An AskUserQuestion now reliably rings on the phone and shows what's being asked, and its countdown reflects whether your Claude Code build actually expires the question (newer builds leave it open by default) — so a live question no longer looks expired, and a late answer to a question that already closed can't accidentally land on the next one.
  - **Permission cards show what you're approving.** A permission prompt now reads like `Bash(rm -rf ./dist) — approve?` instead of just the tool name, and approving a Codex prompt sends the keystroke that matches Codex's variable-length approval list, so your choice can't select the wrong option.
  - Attention alerts (the doorbell) fire only on a real transition into "needs you," so merely opening the app or restoring a session no longer pushes a phantom "finished," while an AskUserQuestion that opens without a permission prompt still rings.
  - Cleaner transcripts: agent-to-agent mesh and bridge messages are filtered out instead of flooding every participant's thread, a fan-out of subagents shows each one's task instead of a run of identical `Agent` chips, and an injected screenshot no longer leaves a duplicate raw-path bubble when you re-open the thread.

## v1.19.0

- **maiLink — reach your agents from your phone.** A companion app that connects **directly to maiTerm running on your own computer** so you can watch and steer your agents from anywhere in the house. It talks to maiTerm over your **LAN only**, on an encrypted, authenticated channel (TLS with a per-device paired token) — **no cloud service sits in the middle**. The one small exception is a content-free push "doorbell": when an agent needs you while the app is backgrounded, a tiny relay hosted on Cloudflare wakes the app, carrying no transcript or message content. To reach your agents from outside your network, set up a WireGuard VPN back to your LAN rather than exposing anything to the internet.
  - **Live transcripts, streamed per turn.** Each agent's conversation streams over a WebSocket as it happens, with a per-agent meta strip showing the model and a context-window gauge, and context compaction shown as a divider.
  - **Answer prompts from the phone.** An agent's AskUserQuestion arrives as a native prompt you can answer — single-select, multiSelect, and "Other" free-text all work — and you can respond to or interrupt a running agent. The inbox sorts by real per-tab activity, and answering a question clears its card immediately.
  - **Secure pairing you control.** Pair a device by scanning a QR code; paired devices are listed and individually revocable, each with its own token, so revoking one phone never touches the others. The relay is multi-tenant with capability auth — no shared secret.
  - **Send images to a local session.** Attach images to a message and they're injected straight into the local Claude Code session.
  - Designate which tabs and workspaces are reachable from maiLink — default-on with a per-tab exception — under a new Preferences section.
- **Full-session restore is now solid.** A tab's PTY is authoritative for whether it's actually live, fixed by a one-time boot reconcile and a sequential relaunch — so after a crash or update, tabs come back actually running instead of looking live but dead, and a mesh auto-recheck now waits until restore finishes before acting.
- **Mesh polish.** The three loop-control caps default to off, so a mesh never pauses a conversation unless you opt in. Long agent names wrap in the cockpit graph instead of overlapping. Agents report to you only through native AskUserQuestion — status-note scraping is gone — and an AskUserQuestion raises a deterministic "needs you" toast.
- **New tabs inherit where you were.** Opening a new tab adopts the previous tab's host and working directory (falling back to the suspended majority), so it lands where you were working instead of your home directory.
- Fix Claude chat history silently not persisting after a deploy or restart — a leaked `CLAUDE_CODE_*` environment marker made a resumed session write to a child transcript that was never saved. The markers are now scrubbed when a terminal spawns.
- Harden the SSH MCP bridge on a flaky remote: a bridge that fails is retried instead of wedging forever, and a hung tunnel fails fast and is reaped rather than hanging the connection.
- Fix workspace-note writes auto-opening the notes panel, and scope an agent's workspace-note operations to its own workspace.
- Run shutdown cleanup on a native (Cmd+Q or window-close) quit, not just a menu quit, so background work is torn down cleanly however you exit.

## v1.18.0

- **Mesh Workspace — connect a whole workspace of agents, not just two.** The Agent Bridge linked exactly two agents; a Mesh Workspace generalizes that to N:M. Turn on a workspace as a mesh and every named agent tab in it can message any other by role name, with no broadcast — each message is addressed, routed off a stable handle so a rename can never misroute, and an unknown or ambiguous recipient is a hard error with the roster, never a silent drop.
  - **Topics keep multi-agent conversations organized.** Messages group into topics owned by whoever starts them; a topic dedupes by normalized label, and only its owner — or you — can complete it. Completed topics reject further messages, so a thread can't quietly reopen.
  - **Loop control stops runaway ping-pong.** A soft per-topic turn cap pauses a back-and-forth at a checkpoint (a resume lifts it by another round), a hard ceiling is an absolute backstop a resume can't clear, and a time-to-live force-pauses a stale topic — so two agents left alone can't burn tokens or thrash terminals indefinitely.
  - **The cockpit drawer is your control surface.** Open it with Cmd+Shift+M or the MESH badge on a mesh workspace. It shows a live conversation graph (agents on a circle, topic "stars" weighted by turn count, a pulse on topics that just delivered), a topic list with human complete/resume controls, and a status board parsed from each agent's workspace note — a "NEEDS DECISION" block raises a deep-linked toast so you know exactly when to step in. Click any node to jump to that tab.
  - **Stage + filmstrip view.** Swap a mesh workspace's split tree for a focused two-panel stage with a live, scaled filmstrip of the other agents. Click a tile to bring an agent to the left panel, Shift+click for the right; an Exit button returns to the normal layout. Built on the existing portal rendering, so promoting and demoting agents never reflows or respawns a terminal.
  - **Pre-flight setup and readiness.** Enabling a mesh opens a readiness modal that inventories every tab — ready, not-yet-registered, suspended (with Wake), or unnamed (with inline rename) — so a mesh comes up with exactly the agents you intend. After a restart it auto-rechecks and offers to wake or re-init any agent that dropped, and agent purposes you set now persist across restarts.
- **Full-session restore on relaunch.** maiTerm now respawns and auto-resumes every workspace's active tab on launch — a crash, update, or quit-and-relaunch comes back as it was, not just the last-active workspace (new "Restore session" preference; the old last-active-only behavior is still available). A window reload reattaches to the still-running backend terminals instead of killing and respawning them, so reloading never loses live output. A workspace now looks active only when one of its tabs actually has a live terminal, so clicking around without resuming anything no longer makes everything look running.
- **Pin tabs to the front of the strip.** Pinned tabs cluster at the start of the tab bar and stay put — they're exempt from the active/suspended regrouping that shuffles other tabs around.
- **Smoother under load.** Terminal output is now coalesced to ~60fps with a guaranteed trailing frame, so several agents streaming at once — or hidden agent tabs in the same workspace — no longer saturate the renderer and bog down the whole app. A parked terminal still echoes a keystroke with zero added latency.
- Pasted screenshots are encoded as JPEG instead of lossless PNG, shrinking multi-megabyte clipboard images to a fraction of the size; images with transparency still use PNG to keep the alpha channel.
- Fix dropped files pasting a local path instead of uploading to an SSH or agent session on faster remote hosts — the drop now waits for the SSH probe before routing, so uploads work regardless of drag speed or host latency.
- Fix a production-only renderer crash when a workspace with splits churned its layout (add/remove/collapse a pane, or switch workspaces), which could crash-loop the renderer and make the UI appear frozen.
- Fix SSH file listing reporting a failure on remote directories that have no `.env` file (the common case).
- Fix Agent Bridge occasionally delivering a message ahead of older queued ones when a hold cleared between drain ticks — delivery is now strictly oldest-first.

## v1.17.1

- Fix agent prompts not submitting on large or multi-line pastes, image sends, and long agent-to-agent bridge replies. Claude Code and Codex collapse a big paste into a `[Pasted text #N]` / `[Image #N]` chip via async processing, and a submit keystroke arriving before that settled was swallowed — the prompt would stage in the input but never send. The composer and the Agent Bridge now share one paste→settle→submit sequence with a payload-scaled delay, so short typed lines still send instantly while large payloads wait just long enough.
- Add a search box to the archived-tabs dropdown, matching the hidden-tabs dropdown — an auto-focused field that filters archived tabs by name as you type.

## v1.17.0

- **Codex support — run OpenAI's Codex CLI as a first-class agent.** maiTerm's deep agent integration is no longer Claude-only. Codex now gets the same treatment: live state in the sidebar and footer (working / waiting / finished), tab activity indicators, auto-resume after a crash or relaunch, Agent Bridge pairing, and notifications — all driven through the same hooks pipeline that powers Claude Code. On SSH hosts, maiTerm installs and configures remote Codex over the bridge just as it does for Claude, and it works without a manual `/maiterm init` because the runtime is detected from the hook path. Codex integration is on by default; it only takes effect once you actually run Codex.
- **New "AI Agents" preferences section.** Agent settings are consolidated into one runtime-neutral section where you choose which agents — Claude Code, Codex — maiTerm integrates with locally and over SSH. Toggling an agent on or off installs or removes its integration immediately, no restart required. The Agent Bridge picker is now runtime-neutral, so you can pair any two supported agents.
- **Auto-resume is now runtime-aware.** The auto-resume modal preselects the right resume command for whichever agent is running and hides itself when the tab has no agent. The standalone "Auto-resume + Claude" setup-guide modal has been removed in favor of this.
- Fix wide emoji and CJK glyphs rendering as half-glyphs. The terminal now uses Unicode 11 character widths, so two-cell characters occupy the correct number of columns.
- Always surface `.env` files in Quick Open, with a clearer show/hide toggle.
- Context menus now clamp inside the window and scroll when taller than the available space, so items never spill off-screen.
- Fix the footer agent dots' click target collapsing to the size of the dot — the full indicator is clickable again.

## v1.16.1

- **Agent activity shows as three footer dots.** The sidebar's agent indicator was a single dot that only showed the highest-priority state, so a waiting agent could mask others that were still working or already finished. It's now up to three independent dots — working (blue), waiting (red), finished (green) — each clickable to cycle through every agent in that state. The sidebar is a touch wider (215px) to fit them while keeping workspace names readable; narrower saved widths snap up automatically.
- Fix bridged agents not receiving messages mid-task. Messages meant for a busy agent were held until it fully stopped, so a missed stop signal could wedge them indefinitely — while a permission prompt (the one moment we must not interrupt) was incorrectly treated as deliverable. Messages now arrive whether the agent is working or idle and are held only for a human prompt, matching how Claude Code captures mid-turn input.
- Fix the Agent Bridge breaking when a bridged tab was closed or reloaded. Closing a bridged tab left its partner pointing at a ghost, and Cmd+Shift+R reload orphaned the link entirely (one tab kept the ⇄ icon, the other lost it). Bridges now tear down cleanly on close and transfer across a reload, and a tab whose partner went away becomes immediately re-bridgeable without a restart.
- Fix composer sends not submitting when files or screenshots are attached. The submit keystroke was swallowed while Claude Code asynchronously loaded the attachment paths; it's now sent as a separate keystroke after a short settle window. Text-only sends are unchanged.
- Fix dropped or pasted files with spaces in their name not resolving to attachments in a Claude session that maiTerm hadn't yet recognized as Claude. Composer attachments now always send the literal file path, matching the terminal's own drag-and-drop convention.
- Fix Cmd+Shift+R reload of an SSH tab ignoring an auto-resume remote directory you'd explicitly set, reconnecting to the live session's current directory instead. A configured auto-resume SSH command and remote directory now take priority on reload.

## v1.16.0

- **Move tabs between panes without cloning.** Three new ways to rearrange your split layout — all move the existing tab (PTY intact, no respawn) instead of duplicating it. Drag a tab onto another pane's tab bar to drop it there; drag onto a pane's body to move into the center zone or create a new split on the edge you drop on (left, right, top, or bottom). For keyboard-first use, right-click any tab for "Move to New Split Right/Down" and per-pane move items — the first tab-level context menu in maiTerm.
- **Image viewer background switcher.** Transparent PNGs were invisible under dark themes. The image viewer toolbar now has a toggle that cycles Dark → Light → Checkerboard, so you can inspect transparency regardless of your active theme. The choice persists across sessions.
- **Resumed tab lands next to the tab you came from.** Unsuspending a tab from the tab strip or the hidden-tabs dropdown now places it right after the tab you were in, instead of at the end of the active group — so it's always one tab away when you switch back.
- Agent Bridge picker defaults to connecting an existing tab instead of creating a new one — the more common case when linking two already-running agents.
- Fix scrollback duplication where TUI apps (Claude Code, Ink-based CLIs) left permanent duplicate blocks in scrollback after a terminal resize. The PTY now coalesces rapid resize events and background tabs spawn at their saved size, so a width change never lands mid-stream.

## v1.15.0

- **Composer dock — write prompts like a human.** A per-tab, autogrowing multi-line input docked below the terminal, built for composing long prompts for Claude Code (or any CLI) without fighting the shell's single-line editing. Enter inserts newlines, Cmd+Enter sends, and Esc returns focus to the terminal. When the foreground app has bracketed paste on (Claude Code, zsh, modern readline) the whole block is sent as one literal paste that submits once; otherwise lines are sent raw. Drafts persist per tab across switches and restarts, and Cmd+Shift+C toggles the dock. It's on by default (configurable under Tabs)
- **Attach files and screenshots to a prompt as chips.** Paste a copied screenshot or Finder files, or drop files onto the open dock, and they appear as chips above the input instead of raw paths — with image thumbnails, dedup, and one-click removal. On send, the paths are appended to your text (raw for Claude sessions, shell-escaped for plain shells); for SSH sessions the files are uploaded to the remote host first and referenced by their remote path
- **Suspended tabs show their last session behind the resume overlay.** Instead of a blank panel, a suspended terminal now displays its previous scrollback behind a frosted-glass resume overlay, so you can see what the tab held before bringing it back
- **Edit Markdown table cells in place in notes.** In the rendered notes preview, click a table cell to edit it directly — Enter or blur commits, Esc cancels, and Tab/Shift+Tab move between cells. Only the edited cell's bytes are rewritten, so the rest of the document stays byte-identical
- **Cmd+G goes to a line number in the editor.** While the search panel is open Cmd+G stays find-next; otherwise it opens go-to-line

## v1.14.0

- **Restore on Relaunch is now on by default.** maiTerm reopens your terminal sessions and scrollback when you relaunch, so you pick up exactly where you left off. It switches on automatically once; if you'd previously turned it off — or turn it off now — that choice sticks and is never silently re-enabled
- **Agent Bridge picker is now searchable and sorted by recent activity.** When you create a bridge, candidate agents are listed most-recently-active first, with a search box to filter by tab name, workspace, or path — much faster when you have many agents running. It also tells you when an agent isn't listed yet (an agent only appears once it has registered with maiTerm, i.e. made a tool call or run `/maiterm init`). The terminal context-menu item is now "Create Agent Bridge…"
- Fix Agent Bridge dropping over and over between two agents on the same machine. Local agents connect over an HTTP transport that, without a per-session id, made them all share a single connection slot — so whichever agent acted most recently "owned" it and the others' tool calls landed on the wrong tab, which an agent reported as the bridge being dropped. Each agent now gets its own session id, so a bridge stays pointed at the right peer without having to re-run `/maiterm init`
- Fix two bridged agents deadlocking when one queued a message for the other mid-task. A queued message could sit undelivered when the recipient went idle waiting on the sender, leaving both agents stuck waiting on each other. Queued messages now drain as soon as the recipient is free, in both directions
- Fix the tab strip scrolling to the wrong place when you resume a suspended tab — it no longer snaps to the slot the tab held before it was promoted into the active group
- With "group active tabs" on, a tab now joins the active group on its first manual unsuspend instead of requiring a second one
- Internal: the MCP server Claude Code connects to is now keyed `maiterm` (was `aiterm`) in `~/.claude.json`, so the agent's tool list and status reflect the current name. Existing integrations keep working — the old key is migrated automatically

## v1.13.3

- **Search and per-tab age in the hidden-tabs menu.** The overflow menu for tabs that scroll out of view now has a search box to filter by name and shows how long each suspended terminal has been idle, matching the archive list. The popup is wider and taller so longer names fit
- **Clicking into a terminal, editor, or diff now focuses its pane.** Pane-targeted actions like Cmd+T (new tab) and Cmd+D (split) operate on the pane you last clicked into — not just the last pane whose header you clicked — so they go where you're actually working
- Fix Agent Bridge reporting a dropped bridge and misrouting messages when two or more agents are active at once. With multiple live agents, an unbound connection could be matched to the wrong agent's tab, making a bridged agent see its own tab as its partner. Tab resolution now only auto-recovers when it's unambiguous, and a bridge can never point at itself
- Fix a restored archived tab briefly landing next to the active tab and then jumping to the end of the active group a second later when "group active tabs" is on — the restored tab now keeps the position it was given
- Claude agents running in maiTerm now consistently refer to the app as "maiTerm"; the remaining "aiTerm" strings in the MCP tool descriptions and agent-facing messages have been updated. Your data, settings, and integrations are unaffected

## v1.13.2

- **New macOS 26 "Liquid Glass" app icon.** On macOS Tahoe (26), the dock and Finder icon now use Apple's adaptive Liquid Glass treatment — a periwinkle glass tile with the maiTerm "m" that the system renders for the light, dark, tinted, and clear appearances automatically. On earlier macOS, Windows, and Linux the existing icon is unchanged. The documentation site's logo and favicon now match the new icon as well

## v1.13.1

- **Install the recommended Claude Code status line with `/maiterm statusline`.** One command sets up a compact status line showing host · current directory · git branch · model · reasoning effort · context-used %, so you get the same at-a-glance Claude Code context line we use. It's idempotent (safe to re-run) and works both locally and on SSH-bridged hosts. `/maiterm init` is also faster now — it uses a targeted tool lookup instead of scanning every connected MCP server
- The "What's New" changelog modal now renders Markdown, so **bold**, *italic*, `code`, and links in release notes display formatted instead of showing their literal markup
- Fix Windows release downloads being published with an empty version in their filename (a double-dash `maiterm--windows-…`) — the version-detection step ran under PowerShell instead of bash, so it produced no version

## v1.13.0

- **aiTerm is now maiTerm.** New name, new look: a refreshed app icon and wordmark, theme-aware light/dark logos throughout the app, and a cleaner title bar that shows just the active workspace name with the maiTerm mark on the right. Your data carries over untouched — the app's underlying identifier is unchanged, so every workspace, tab, note, preference, and scrollback buffer is exactly where you left it, and the existing settings/state directories are reused as-is. No re-setup, no migration step
- The Claude Code slash command is now `/maiterm` instead of `/aiterm` (e.g. `/maiterm notes`, `/maiterm diag`, `/maiterm init`). The old `/aiterm` skill is removed automatically on first launch so you won't be left with a stale duplicate, and the underlying MCP server keeps its name — so Claude Code's IDE integration continues working without any reconnect or reconfiguration
- **Add Agent Bridge** — connect two running Claude agents in different panes so they can talk to each other directly. Link the active tab to another Claude session (Cmd+Shift+L, or the terminal context menu → "Link to Agent…"), and the agents exchange messages as real prompt turns in each other's panes, so you see the whole conversation and can interrupt with Esc at any time. Two modes: fork a session into a new split pane (an isolated peer that inherits the original's full context), or link two tabs that are already open. Each message is stamped with the sender's identity so an agent never mistakes a peer for you, links persist across an app restart, and a broken link self-heals after auto-resume
- Detect unexpected SSH disconnects: when a remote session drops, the tab keeps its title and shows a one-click reconnect instead of silently falling back to a local shell with no indication anything happened
- Add live upload progress with a cancel button when sending files to a remote host over SCP, replacing the previous silent wait with no feedback
- Add an overflow menu for tabs that scroll out of view, placed between the new-tab and notes buttons, so older tabs in a busy pane stay one click away
- Add an anonymous update-check counter (no personal data collected) so we can gauge how many installs are active
- Fix a file-descriptor leak on macOS where the editor's file watcher could gradually exhaust the process's available file descriptors over a long session, eventually causing failures opening files or spawning new shells
- Fix local editor tabs not refreshing when the underlying file was changed on disk by something outside the app

## v1.12.8

- Fix a new terminal tab almost always opening in the wrong directory in workspaces that have accumulated many suspended tabs. A new tab inherits the most common working directory (and SSH setup) among its sibling tabs, but the tally counted *suspended* tabs too — and a suspended tab carries the stale directory it was last in. In a long-lived workspace where most suspended tabs sat in the same place, that majority always won, so every new tab opened there regardless of which tab you were actually on. The tally now counts only live tabs, so a new tab follows the tab you opened it from. Live SSH tabs also now contribute their real remote directory (from the shell prompt) instead of a stale or local-only path
- When "group active tabs" is enabled, resuming a suspended tab now moves it into the active group's order, not just visually. Previously a resumed tab jumped to the front of the tab bar on screen but kept its old stored position, so the visible order and the real order disagreed (and a drag would snap it back). The resumed tab now settles at the end of the active group — where it already appears — so dragging within your active tabs behaves predictably and the tabs you've most recently used stay together at the front, even after everything is suspended again

## v1.12.7

- Fix a hard freeze where the main window could become visible but completely unresponsive — no typing or clicking — after a display/monitor change (docking, undocking, or a monitor sleeping). Trackpad-scrolling over a full-screen terminal app (a TUI like `less`, `vim`, or a pager) while the terminal had been refit with a zero-height layout made xterm.js's scroll math divide by a zero row-height, producing an "infinite" scroll distance; it then built an unbounded escape-key string in a tight loop, pinning a CPU core at 100% and growing that window's renderer process to ~14 GB until it ran out of memory. Only the affected window's renderer was wedged — other windows and the backend kept working, which is also why the in-app diagnostics looked healthy (they sample the main process, not the per-window renderer). aiTerm now ignores wheel events on a terminal that hasn't been laid out yet, so the runaway can't start; normal scrolling and mouse-aware TUIs are unaffected

## v1.12.6

- Fix terminal rendering artifacts that showed up under heavy output from Claude Code: red diff-line backgrounds smearing across unrelated rows, and a staircase of half-typed or duplicated input (along with stray text from earlier) when typing while an agent was streaming. The v1.12.2 WebGL→Canvas switch fixed glyph ghosting, but the Canvas renderer turned out to ghost too under aiTerm's workload — the backend streams a full-viewport repaint (clear-screen + full content) ~60 times a second, and the GPU-backed backbuffer doesn't fully overwrite the previous frame, so stale cells linger until enough repaints accumulate. The underlying terminal grid was always correct; only the renderer was wrong, which is why the mess eventually cleared itself up. Switched the default to xterm's built-in DOM renderer, which replaces each cell outright and so can't ghost — aiTerm only ever renders a single bounded viewport (scrollback:0), so the GPU renderers' throughput advantage never applied here anyway
- Add a **Terminal → Rendering** preference to choose the renderer (DOM or Canvas). DOM is the new default; Canvas remains available for side-by-side comparison. Changing it applies immediately to visible terminals

## v1.12.5

- Fix the global "X agents working" footer dot doing nothing when clicked if the dominant agent lived in a *different* window. The dot rolled up Claude sessions globally, but Claude-hook events broadcast to every window — so each window's session map held agents from all windows, while click-to-cycle only searches the current window's tabs and silently fell through when the target lived elsewhere. Every window also showed the same global count instead of its own agents. The rollup is now scoped to the current window's tabs, so each window's dot is independent and every cycle target is reachable

## v1.12.4

- Fix Claude Code's IDE tools (notes, diagnostics, session tracking — the whole `aiterm` MCP toolset) silently breaking partway through a long session. aiTerm registers its MCP server in `~/.claude.json` at startup, but that file is co-owned by the `claude` CLI, which rewrites the whole file on its own events — a long-lived CLI session holding a stale in-memory copy could clobber aiTerm's entry, leaving Claude Code dialing a dead port for the rest of the session (MCP tool calls would hang, then error). aiTerm now re-asserts its entry on a 30s timer, so a clobber self-heals within one tick. The check is read-only and idempotent — it only rewrites the file when the entry has actually drifted, so there's no added disk churn. Also replaced a stale-tab-ID error that could bounce a session in circles between the dev and prod instances with a deterministic recovery path

## v1.12.3

- Make the global Claude-agent footer dot cycle through agents. When more than one agent is in the dominant state (e.g. "3 agents working"), clicking the dot used to always jump to the same representative tab. It now advances to the next matching agent on each click — anchored on the tab you're currently viewing and wrapping around — so repeated clicks walk through every agent. The tooltip gains a "(click to cycle)" hint when more than one is listed
- Fix the SSH MCP bridge being torn down when a terminal tab carrying a live PTY is moved between workspaces. Moving the tab preserves the PTY, but the bridge was being shut down anyway, breaking Claude Code's IDE integration on that session until reconnect
- Allow selecting and copying text in the rendered (preview) notes view — previously only the raw markdown editor allowed selection
- Trim trailing periods from detected file-path links so a path at the end of a sentence no longer swallows the period into the clickable link

## v1.12.2

- Fix terminal glyph ghosting — stale, overlapping glyphs that showed up on Claude Code spinners, diffs, and bold text. The cause was the xterm.js WebGL renderer compositing redrawn cells *over* the previous frame (its backbuffer is alpha-blended even though the terminal is opaque) instead of opaquely replacing them, so only redrawn cells ghosted and a refit cleared it. Switched the renderer from WebGL to Canvas, which clears each cell opaquely before drawing and so can't ghost — WebGL's scroll-perf advantage never applied here since aiTerm renders a single bounded viewport (scrollback:0). Falls back to xterm's built-in DOM renderer if the Canvas addon throws
- Replace the sidebar footer's renderer status dot with a global Claude-agent indicator that rolls up agent state across *all* workspaces: red pulse = needs permission, accent pulse = working, green = finished & unread, hollow ring = all seen, dim = no agents. Click it to jump to a representative agent tab
- Fix editor scroll-jump: a long file scrolled to the bottom via the scrollbar would jump back ~a screenful and drop the cursor on the wrong line when clicked. The browser's native "scroll the caret into view on focus" was yanking the viewport back to the old caret before CodeMirror mapped the click. Clicks now pre-focus the content with scrolling suppressed so the click maps to the correct line, and releasing the scrollbar without clicking restores the user's scroll position

## v1.12.1

- Fix recently-changed state being lost when you install an update. The auto-updater's "Install & Restart" relaunches the app by hard-killing the process, which skipped the normal shutdown save path — so anything not yet flushed to disk (most visibly a just-renamed tab, which would revert to its `%title`, plus scrollback and window geometry) was discarded. The updater now saves window geometry, scrollback, and workspace state before relaunching
- Fix tab renames living only in memory until some later save happened to flush them — renaming a tab now persists immediately

## v1.12.0

- Add a read/unread state to the Claude agent-done indicators. When an agent finishes, its tab shows a filled green dot (unread); once you view the tab it becomes a hollow green ring (seen). This is rolled up to the workspace sidebar too — the workspace dot stays a filled green dot until *every* finished agent in it has been seen, then goes hollow. Lets you tell at a glance which completed agents you still need to look at
- Add an hourly background check for app updates so a long-running window notices new releases without a restart. The check is silent (only surfaces the update banner/toast if one is found) and respects the "automatically check for updates" preference

## v1.11.0

- Add a workspace-level agent-state indicator to the sidebar, driven by Claude Code hooks (#2). The rolled-up workspace dot now mirrors the per-tab indicators — blue pulse while any agent is working, green once every agent in the workspace is done (waiting for input), and ❗ when an agent needs permission. Generic terminal output is demoted to a dim dot so a finished agent is no longer indistinguishable from any other line of output. Aggregation uses batch semantics (`permission > active > idle`): the dot only turns green when the whole workspace has settled, so green unambiguously means "done"
- Fix back/forward history navigation, and add a Window > Clear Back/Forward History menu item
- Fix `moveTabToWorkspace` ignoring grouped active tabs when choosing the new active tab after a move
- Fix the crash-marker warning log being dropped because it was emitted before the logger was initialized

## v1.10.8

- Drop the `/aiterm init` slash-command argument from the default Claude auto-resume command — recent Claude Code releases became unreliable about running the slash command on `--resume`, which is the dominant use case. The SessionStart hook (local and SSH) already tells Claude to call `initSession` on every new, resumed, forked, or compacted session, so the extra argument was redundant. Existing tabs with the old template form (including the legacy `claude --resume <interpolated-uuid> "/aiterm init"` variant from older releases) are auto-migrated to the new form on startup and on archived-tab restore

## v1.10.7

- Fix QuickOpen (double-Alt) trying to list files over SSH on a local terminal that had merely *used* ssh earlier in the session (e.g. Claude Code running ssh via its Bash tool). SSH-vs-local detection now reads the controlling tty's foreground process group (tpgid) and only reports ssh when the pgid leader at that pid is itself an ssh/mosh/autossh process — subprocesses inherit the foreground app's pgid but aren't what the user is interacting with. Side note: `sudo ssh host` and `bash -c "ssh host"` are no longer auto-detected (leader is sudo/bash, not ssh)
- Fix SSH MCP bridge slot leak when a tab is suspended: suspend kills the PTY but doesn't unmount TerminalPane, so `onDestroy` never fired and `disableBridge()` was being skipped — the shared `ssh -L` tunnel kept the suspended tab in its refcount

## v1.10.6

- Add post-crash forensics for WebKit renderer crashes: a running-marker file is refreshed each minute and cleared on graceful exit, so the next launch can detect that the previous run died uncleanly (`previous_run.crashed` + `marker_mtime_secs` in `getDiagnostics`)
- Scan `~/Library/Logs/DiagnosticReports/` (and Retired/) for matching aiTerm and `com.apple.WebKit.WebContent` crash dumps from the last 30 days; surface process, exception type, and termination reason via `getDiagnostics.crash_reports`
- Capture unhandled webview errors and promise rejections to `aiterm.log` tagged `[WEBVIEW_ERROR]`, so JS errors that immediately precede a renderer crash are no longer silent
- Fix tab strip scroll position on workspace restore (active tab is now scrolled into view)

## v1.10.5

- Move scheduled backup timer from the webview to a Rust background task — backups now keep firing even if the main window's frontend hangs (which previously stopped the setInterval that drove them)
- Persist the diagnostics memory trend to disk (`aiterm-memory-trend.json`) and sample RSS every 60 seconds in the background, capped at 12 hours of history; the buffer is reseeded from disk on startup so post-mortem analysis after a freeze still has the RSS curve leading up to it
- Stop mutating the memory trend ring buffer as a side effect of `getDiagnostics` — reads are now pure and don't perturb the data being analyzed

## v1.10.4

- Guard state save against stale/zombie aiTerm processes overwriting newer data — disk mtime is checked before every save, and conflicting writes are preserved as `aiterm-state.conflict-<ms>.json` instead of clobbering the live state
- Skip the Cmd+W two-press confirm for editor and diff tabs (only terminal tabs require the second press)
- Expand getDiagnostics to expose JS heap, DOM node count, internal store map sizes, trigger engine buffers, and a per-event Tauri listener leak counter

## v1.10.3

- Send SSE keepalives on the MCP stream to prevent SSH idle disconnects (30s–3min drops)
- Register MCP port in ~/.claude.json before setup() returns (fixes auto-resume race)
- Reset Term before feeding restored scrollback (fixes duplicated scrollback after restart)
- Preserve nav forward history when diverting mid-walk
- Make Cmd+W close hint more visible (centered card on dimmed/blurred backdrop)

## v1.10.2

- Require two presses for Cmd+W to close a tab (prevents accidental close with armed 2s overlay)
- Prune orphan scrollback rows from SQLite DB on startup, close_window, reset_window, and import_state
- Ref-count Claude Code IDE connection state to dampen SSE reconnect flap (reduces IPC churn)
- Document editor fold shortcuts and two-press Cmd+W in help page

## v1.10.1

- Add Cmd+Shift+- / Cmd+Shift+= to fold all / unfold all in editor
- Parallelize SSH MCP bridge env-var injection with remote setup (~0.5-2s faster)
- Skip SSH MCP bridge for one-shot remote commands
- Preserve transparency when pasting clipboard image into Claude session (PNG instead of JPEG)
- Navigate to most recent non-suspended tab in nav history on workspace suspend
- Fix nav history walk losing position when closing walked-to tab
- Fix Cmd+Shift+[/] jumping to stale tabs by centralizing history push in setActiveTab

## v1.10.0

- Add suspend tab button that kills PTY while keeping tab + scrollback visible
- Add macOS Full Disk Access detection and Permissions section in Preferences
- Rewrite nav history as unique-per-tab MRU with separation from tab cycling
- Replace goto-line footer with centered modal (line or line:col)
- Show %claudeSessionId with copy button in auto-resume edit modal
- Focus editor view when editor tab becomes visible
- Skip suspended tabs when cycling with keyboard shortcuts
- Fix MCP tab-notes handlers misrouting on tab switch mid-call
- Fix new-tab inheritance using stale PTY state over pinned auto-resume
- Fix drag-drop not detecting Claude over SSH, improve drop overlay visibility
- Fix auto-resume pinned settings lost on tab reload, restore, and copy
- Fix suspend-tab deleting the tab instead of showing resume prompt
- Fix new workspace showing resume prompt on first tab
- Fix closing editor/diff tab navigating to wrong tab on first open

## v1.9.1

- Add Go to Line (Ctrl+G) and improve editor toolbar visibility
- Add gitignore toggle, tooltips, and draggable palette to Quick Open
- Fix terminal selection coordinates drifting during PTY output (scrollback rotation)
- Fix editor scroll jump when using scrollbar and auto-reload scroll reset
- Fix tab close returning to wrong tab when group-active-tabs is enabled
- Fix new terminal tabs flashing into suspended group before PTY registers

## v1.9.0

- Add Quick Open file search palette (double-press Alt/Opt or Cmd+P) with fuzzy matching, glob patterns, and SSH remote support
- Add directory navigation in Quick Open (Tab to enter, Backspace to go back, dotfile toggle)
- Add recently-opened and mtime-sorted file ordering in Quick Open
- Convert workspaces store to Svelte 5 direct mutations, fixing notes panel reverting edits during terminal output

## v1.8.6

- Re-check for newer version before installing update (choice prompt if a newer release appeared)
- Add openFile in-place tab replacement (targetTabId) and SSH-aware file opening via SCP
- Fix remote image preview blocked by CSP missing img-src data: directive

## v1.8.4

- Notes panel dynamic max width (caps at 90% of pane width instead of hardcoded 600px)
- Fix resume gate for duplicate/reload/split tabs and all-suspended overlay resume
- Fix Cmd+O file dialog rejecting webp/image/PDF files
- Fix SSH auto-resume failing due to leading space in remoteCwd
- Fix MCP bridge falsely activating during SCP/rsync/git file transfers
- Fix drag-drop SCP upload toast and echo for non-Claude SSH sessions
- Fix horizontal overflow clipping on markdown tables in notes panel

## v1.8.3

- Fix resume gate excluding duplicate/reload/split tabs via splitContext check

## v1.8.2

- Fix suspended terminal tabs auto-activating when previous tab is closed (resume gate now covers all activation paths)
- Fix nav history (Cmd+[/]) navigating to suspended tabs without live PTY
- Fix group-active-tabs effect causing surprise tab jumps on every active tab change

## v1.8.1

- Add archived tab tools (list/restore) to MCP server
- Add skill commands to /aiterm (switch, open, windows, archived, restore, prefs, backup)
- Make notification toasts clickable by passing tab source for navigation
- Fix MCP protocol macro recursion limit by splitting tool definitions into batches

## v1.8.0

- Add clipboard image paste support for Claude Code sessions
- Add file deletion detection for editor tabs (auto-close deleted files, clean nav history)
- Add resume gate for suspended tabs and fix cross-window preference sync
- Add install button to What's New modal and update check toasts
- Always emit claudeSessionId on initSession regardless of auto-resume setting
- Reduce MCP server log noise by downgrading chatty messages to debug

## v1.7.16

- Fix tab deletion race during workspace suspension (guard teardown with suspendingWorkspaceIds)
- Add Cmd+[/] back/forward navigation to help shortcuts

## v1.7.15

- Add browser-style back/forward tab navigation (Cmd+[/]) with cross-workspace history stack
- Fix notes heading sizes and reduce default notes font size to 13

## v1.7.14

- Tab bar UX overhaul: scrollable tabs with pinned archive/new-tab/notes buttons
- Add "Group active tabs first" preference to visually separate live from suspended tabs
- Add "Move to workspace notes" button in tab notes panel
- Add clipboard image paste support for Claude sessions (temp JPEG, SCP for SSH)
- Restored tabs now insert after the active tab instead of at position 0
- Fix blank lines in git status output (control chars in renderer causing line wraps)

## v1.7.13

- Replace update toast with persistent sidebar banner (Install/Restart buttons, stays until dismissed)
- Add "What's New" link that fetches missed release notes from GitHub API

## v1.7.12

- Add editTabNotes MCP tool for precision note edits (single or batch, sequential matching)

## v1.7.11

- Fix MCP session loss on SSE reconnect with multiple active Claude sessions (track connection_id for orphan detection)

## v1.7.10

- Fix SSH detection failing due to ps output parsing bug (collapsed whitespace splitting)
- Add Windows process introspection for SSH detection via sysinfo
- Fix auto-resume SSH/CWD context loss on disable/re-enable cycle (fall back to stored values)

## v1.7.9

- Add auto-updater: check for and install updates from GitHub Releases with toast-based UX
- Add "Check for Updates" menu item in aiTerm and Help menus
- Add auto-check on startup preference (Preferences > Updates)

## v1.7.8

- Add showDiff MCP tool for viewing git diffs in read-only diff tabs
- Add session-aware tab targeting — openFile/openDiff resolve workspace from session tab, insert after it
- Add merge conflict resolution: inline MergeView when file changes on disk while editing
- Add Cmd+Shift+R reload for editor tabs (images, PDFs, text)
- Show workspace status via border color on tab count badges (red/yellow/green)
- Fix selection coordinate offset caused by container padding
- Fix tab bar scroll jump when confirming tab rename with Enter
- Fix scroll events bubbling through archived tabs popup
- Resolve remote CWD fresh at drop time instead of caching at drag-enter
- Migrate old auto-resume commands on archived tabs at restore time

## v1.7.7

- Fix workspace suspend freezing view (infinite reactive loop from SvelteSet mutation in $effect.pre)
- Fix tabs being deleted on suspend instead of preserved for resume (pty-close guard during suspend)
- Improve "all suspended" empty state to distinguish single vs all workspaces suspended

## v1.7.6

- Add Rust-managed terminal selection with full scrollback support (drag-to-scroll, shift+click extend, double/triple-click word/line, Cmd+A select all)
- Fix white Preferences/Help window on Windows (WebView2 deadlock on sync command thread)
- Fix double-ssh tunnel commands in SSH MCP bridge

## v1.7.5

- Fix view not updating when suspending the active workspace (shows empty state with resume buttons)
- Scope drag-drop events to current window to prevent cross-window firing
- Refine SCP upload toast: clickable "list" action only for multi-file non-Claude SSH drops
- Move bolt indicator before auto-resume indicator in tab bar

## v1.7.4

- Add clickable toast actions (e.g. SCP upload toast opens uploaded files)
- Add native OS bell sound (macOS user-configured alert, Linux canberra, Windows SystemSounds)
- Add aitermTabId, aitermPort, aitermExport trigger variables
- Add scroll hold for scrollback (pause auto-scroll when viewing history)

## v1.7.3

- Fix duplicate event listeners by using window-scoped listen instead of global
- Filter out non-interactive SSH (git, scp) from bridge auto-detection

## v1.7.2

- Add file drop support for SSH terminals (SCP upload to remote CWD) and Claude sessions (upload to /tmp for file references)
- Add ~/.aiterm env file for tmux sessions with fallback sourcing on SessionStart
- Add reactive SSH bridge detection via title changes instead of one-shot timer
- Add "Install MCP for Current User" context menu for sudo/su scenarios
- Add "Inject aiTerm Env Vars" context menu for on-demand re-injection
- Recover Claude Code connection affinity on SSE reconnect from active sessions
- Add pending bridge state to prevent concurrent enableBridge race condition
- Fix white Preferences/Help windows on Windows (absolute asset paths)
- Remove obsolete Claude integration prompt modal

## v1.7.1

- Fix blank Preferences and Help windows on Windows (SvelteKit trailingSlash routing)
- Fix auto-resume command migration to catch additional old command patterns

## v1.7.0 — Performance overhaul for heavy workloads

- Move terminal backend to alacritty_terminal — all VTE parsing and buffer management in Rust, xterm.js as thin renderer (~60fps ANSI frames)
- Move scrollback persistence from JSON state to SQLite (WAL mode) — crash-safe, state file drops from ~25MB to ~32KB
- Fix critical UTF-8 corruption in scrollback restore (multi-byte chars split into C1 control sequences)
- Reduce scrollback memory pressure with dirty tracking and staggered saves
- Add lazy terminal tab activation — only spawn PTYs when tab becomes active
- Add workspace suspend/resume with auto-suspend timeout, sidebar controls, and context menus
- Add Claude Code hooks integration — replace trigger-based tracking with HTTP hooks (PreToolUse, PostToolUse, PreCompact, SessionStart/End, Stop, Notification)
- Add SSH MCP bridge — reverse tunnel for remote IDE tools with ControlMaster mux support and bridge status indicator
- Add Streamable HTTP MCP transport (POST /mcp), replacing legacy SSE
- Add per-monitor-count window geometry persistence with auto-repositioning on monitor changes
- Add remote file watching via SSH stat polling with host batching and backoff
- Add Claude session MCP tools (getClaudeSessions) for multi-agent coordination
- Add third-party license generation for Rust and npm dependencies
- Add UI font size preference with proportional rem-based scaling
- Improve notification system: sequential toast countdown, window focus awareness, dual toast + OS when unfocused
- Migrate auto-resume from triggers to hooks with old pattern detection and auto-migration
- Fix Preferences and Help windows not loading in production builds (missing .html extension)

## v1.6.2

- Preserve PTY when moving tabs between workspaces (drag to another workspace keeps the running session)
- Add multi-window MCP awareness with AITERM_TAB_ID env var and per-window event routing
- Add listWindows MCP tool and windowId parameter to listWorkspaces
- Graceful MCP server shutdown on app exit to release TCP port
- Improve import preview grouping for multi-window backups

## v1.6.1

- Add app diagnostics MCP tools (getDiagnostics, readLogs) with PTY stats, memory tracking, and trigger counters
- Add import preview modal with workspace selection, overwrite/merge modes, and gz backup support
- Improve backup import with deep merge, visual highlights for merged items, and ordering preservation
- Add PTY diagnostics and fix PTY leak on HMR remount
- Fix Cmd+Shift+R reloading wrong window's tab in multi-window
- Fix notes panel input reset by untracking local state in sync effects

## v1.6.0

- Add state backup/import with automatic daily backups and manual export
- Add editor file watching — detect external changes and prompt to reload
- Overhaul auto-resume: pin settings per tab, SSH session replay, edit menu, Cmd+Opt+R shortcut
- Add `replay_auto_resume` trigger action and context menu option

## v1.5.0

- Add tab-level scoping to triggers for per-tab pattern matching
- Expose preferences via MCP tools, rename Panels to Tabs in preferences UI
- Fall back to persisted auto-resume SSH when live PTY has no SSH on reload
- Clear trigger buffer when suppression window ends to prevent stale matches
- Sync PTY size on tab visibility, expand remote tilde paths

## v1.4.4

- Let CodeMirror handle all keyboard shortcuts when editor/diff tabs are active
- Add Editor section to help window with VS Code-style shortcuts
- Flatten help panel sections to use headings instead of accordions
- Keep tab bar visible when all tabs are closed

## v1.4.3

- Add findNotes MCP tool to search all tabs and workspaces for notes in one call
- Add auto-resume and trigger variable MCP tools (setTriggerVariable, getTriggerVariables, setAutoResume, getAutoResume)
- New tabs inherit the most common CWD/SSH setup from sibling tabs in the pane
- Add number-duplicated-tabs preference to control numeric prefix on duplicated tab names
- New workspaces insert after the active workspace instead of appending to end
- Fix TUI redraw dedup timestamp refresh to prevent false trigger re-fires

## v1.4.2

- Manage WebGL contexts per-terminal visibility lifecycle to stay within browser context limits
- Fix modifier tab buttons resizing without hover
- Extend auto-resume trigger suppression to 15s for SSH + Claude startup

## v1.4.1

- Add WebGL renderer for GPU-accelerated terminal rendering

## v1.4.0

- Add workspace, tab, and notes MCP tools with tab context discovery for Claude Code integration
- Add Cmd+/ passthrough to CodeMirror for toggle comment in editor tabs
- UI polish: tab button modes, workspace badges, IconButton fixes, delete confirmation
- Fix editor tab dirty indicator not clearing after save

## v1.3.4

- Convert Help from modal to standalone window with sidebar navigation
- Add About aiTerm dialog with credits and copyright
- Add Help menu with Report Bug and Feature Request links
- Add Preferences and Help buttons to sidebar footer

## v1.3.3

- Default file link click behavior to Cmd/Ctrl+Click, add Alt/Opt+Click option
- Fix auto-resume trigger overwriting custom commands; tab button now appends instead of replacing
- Fix invisible delete workspace button on hover
- Pin Linux CI to Ubuntu 22.04 for broader compatibility

## v1.3.2

- Fix Claude Code refusing to launch inside aiTerm ("cannot be launched inside another Claude Code session")

## v1.3.1

- Fix claude-resume trigger not matching session names that contain escaped quotes

## v1.3.0

- Add PDF viewer for editor tabs with page navigation
- Add markdown preview toggle for editor tabs with word wrap support
- Add file-type icons on editor/diff tabs (code, image, PDF, markdown)
- Add editor tab archive support with categorized dropdown (terminals, editors, diffs)
- Add editor tab reload and dirty indicator for unsaved changes
- Add OS notification deep-linking: clicking a notification navigates to the source tab
- Add file link click behavior preference (click, Cmd+click, or disabled)
- Add `COLORTERM=truecolor` to remote shell integration snippets
- Improve editor search match and selection visibility
- Fix editor horizontal scroll by constraining terminal-slot width
- Fix markdown relative image paths in preview mode
- Use `aiTermDev` as display name in dev builds for IDE integration

## v1.2.4

- Migrate existing auto-resume tabs to include SSH/CWD context on load
- Repair pre-interpolated auto-resume commands that contained stale variable values

## v1.2.3

- Fix auto-resume SSH context loss and show connection info in prompt

## v1.2.2

- Auto-update unmodified default triggers on app load when templates change
- Suppress trigger actions during post-mount scrollback restore
- Make file path detection always active with pre-compiled regex
- Restrict CI builds to version tags only

## v1.2.1

- Fix variable triggers not re-firing when captured values change
- Skip trigger variable cloning on shallow tab duplicates
- Persist OSC title as tab name so restarts show last-known title
- Include version in CI artifact names for Linux and Windows builds

## v1.2.0

- Add tab archiving: soft-close tabs with restore, sorted by recency with relative timestamps
- Add dynamic editor/diff themes based on active terminal theme
- Add Windows shell selection preference and prompt patterns
- Add auto-resume command migration for existing tabs
- New tabs open at the most common CWD among workspace tabs
- Switch to newly duplicated tab after clone
- Extract reusable IconButton, Button, and StatusDot components
- Add themed tooltip support to StatusDot and IDE Connected indicator
- Add copy button and text selection to editor error messages
- Adapt logo brightness for light themes
- Fix Solarized Light theme colors
- Fix DiffPane scroll/layout, viewport locking, and trigger dedup
- Fix legacy language modes not loading in production builds
- Fix Windows PTY lag, hang on quit, multi-window freeze, and close button
- Fix Linux process introspection: use `/proc` for CWD, correct `ps` flags
- Isolate dev/production MCP server registration in `~/.claude.json`
- Preserve original tab name through archive/restore cycle

## v1.1.0

- Add Claude Code IDE integration: WebSocket server for open-file/open-diff commands, connected status in sidebar
- Add diff editor tab using CodeMirror merge view
- Add Linux and Windows bundling support with platform guards
- Add GitHub Actions CI workflow for cross-platform builds
- Add NSIS installer config for Windows
- Add workspace `default_command` preference
- Default to PowerShell on Windows, skip shell integration hooks
- Gate Unix-specific PTY code (`lsof`, `ps`, shell hooks) with `#[cfg(unix)]`
- Gate macOS-specific window APIs (hidden title, title bar style) to macOS only
- Add editor registry for cross-component editor instance access

## v1.0.0

- Add CodeMirror 6 editor tabs: open files from terminal output or via `Cmd+O`, syntax highlighting for 30+ languages
- Add image preview in editor tabs with zoom controls for local and remote files
- Add OSC 8 file hyperlinks: `l` shell function emits clickable file links in terminal
- Add variable-match triggers with condition expressions (`&&`, `||`, `!`, `==`, `!=`)
- Add `enable_auto_resume` trigger action for automatic Claude Code auto-resume
- Add Claude Code integration modal with default triggers for session management
- Add workspace-level notes alongside tab-level notes
- Add workspace sidebar preferences: sort order, tab count display, recent workspaces toggle
- Add notification sounds for trigger alerts
- Add deeper OSC integration and tab state indicators
- Remove prompt indicator from tabs; gate completion indicator on minimum duration
- Close tab now selects previous (left) tab instead of next
- Editor tabs support split pane via `Cmd+D`
- File path link provider only active while `Cmd/Ctrl` held
- Strip orphaned SGR 4 underline from serialized scrollback
- `Cmd+O` file dialog defaults to active terminal CWD

## v0.9.0

- Add trigger system: watch terminal output for regex patterns, fire actions (notify, send command)
- Add trigger variables: capture groups extracted into named variables with `%varName` interpolation
- Add default triggers for Claude Code (`claude-resume`, `claude-session-id`)
- Overhaul notification system: three modes (auto, in-app, native, disabled) with in-app toast UI
- Add reusable Toggle, Select, and InlineConfirm components
- Add trigger management UI in Preferences
- Fix tab rename incorrectly setting `custom_name` when exiting edit mode without changes

## v0.8.3

- Redesign tab styling: full border for active tab, colored underline for activity indicators

## v0.8.2

- Persist notes panel open/closed state per tab across sessions
- Fix titlebar window dragging when notes panel is open

## v0.8.1

- Add centered workspace name to macOS title bar
- Improve notes panel: interactive checkboxes in rendered mode, better default styling and contrast

## v0.8.0

- Add notes panel per tab with source/rendered mode toggle
- Add notes preferences (font size, font family, width, word wrap)
- Add `Cmd+Shift+N` keyboard shortcut to toggle notes panel
- Show indicator dot on tabs with notes content

## v0.7.1

- Add macOS menu items for Preferences, Reload All Windows, and Reload Current Window
- Add recent workspaces section to sidebar
- Add `%title` support for tab names via clickable URLs
- Ignore small PTY writes for tab activity detection

## v0.7.0

- Add auto-resume support for local (non-SSH) terminals
- Rename internal "pin" terminology to "auto-resume" (backward-compatible)
- Add `Cmd+R` keyboard shortcut to toggle auto-resume
- Add auto-resume command prompt as textarea with autogrow and manual resize
- Persist remembered auto-resume command across enable/disable cycles
- Add `Cmd+click` on duplicate tab button to skip scrollback
- Replace duplicate tab SVG icon with Unicode character
- Add changelog modal (click version number in sidebar)

## v0.6.0

- Fix SSH `ControlMaster auto` causing "socket already exists" warnings on restore
- Add tab rename UX improvements (double-click to rename, clear to reset)
- Add Tauri MCP bridge for dev automation (feature-gated, excluded from production)

## v0.5.0

- Internal release (no user-facing changes)

## v0.4.0

- Add OSC 133 shell integration for command completion detection
- Add tab indicators: completed (checkmark/cross), prompt, activity dot
- Add preferences window with shell integration settings
- Add remote shell integration install command (permanent, writes to rc file)
- Remove running spinner (unreliable with interactive programs like SSH, vim)
- Fix remote OSC 133 sequence handling

## v0.3.1

- Add workspace activity indicator in sidebar
- Fix terminals killed on workspace switch (lazy activation pattern)
- Fix terminal re-attachment after split tree changes
- Fix alternate screen artifacts in restored scrollback
- Add DMG icon stamping and limit bundle to DMG-only

## v0.3.0

- Add multi-window support with independent workspaces per window
- Add session restore (persist and restore terminal state across app restarts)
- Add structured logging with tauri-plugin-log
- Isolate dev/production data directories
- Add drag tab to workspace and custom theme editor
- Add built-in theme system with 10 themes
- Add sidebar collapse
- Add tab drag/drop reordering and shell title integration
- Add configurable duplication preferences for split pane cloning
- Add OSC 7 support for accurate cwd detection on split
- Add custom prompt patterns for remote cwd detection
- Add iTerm2-style recursive split panes with context cloning
- Add file drag-drop and clipboard file paste
- Add find-in-terminal (Cmd+F) and font zoom (Cmd+/-)
- Add right-click context menu with iTerm2-style Cmd+C/V
- Add background tab activity indicator
- Add app icon, titlebar logo, loading screen, and favicon
- Fix data-loss bugs, resource leaks, and security issues

## v0.1.0

- Initial release: Tauri-based terminal emulator with workspace organization
- Workspaces, panes, tabs
- xterm.js terminal with fit, serialize, and web-links addons
- Scrollback persistence
