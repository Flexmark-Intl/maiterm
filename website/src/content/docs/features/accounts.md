---
title: Agent Accounts
description: Hold more than one Claude Code login and run them side by side — a client's account in one tab, your own in the next, with no signing out.
---

Claude Code has a single login slot. One credential, shared by every terminal you open, so working across two organisations means `/logout`, `/login`, a browser round trip — and it takes every tab with it. The agent offers no way to switch, and no way to be two identities at once.

**Preferences → Accounts** holds as many logins as you need, and every tab starts under the one you have made active. Pick an account, open a tab, pick another, open the next — and the client's account is working in one while your own runs in the tab beside it, at the same time.

## What maiTerm actually holds

For the tabs on this computer, nothing — and this is the load-bearing distinction in the whole feature. (The exceptions are opt-in: a token for [SSH hosts](#ssh-hosts), which local tabs can [use too](#local-tabs-on-the-1-year-token) if you switch that on.)

Each account is its own **configuration directory**. maiTerm creates the directory, links your existing setup into it and tells the agent to use it — and stops at the credential: the agent runs its own sign-in, stores it its own way, refreshes it on its own timer and signs out of it on its own. maiTerm never reads, writes or parses a login, and never touches the keychain entry or credentials file one lives in.

That means there is nothing for maiTerm to get wrong when the credential format changes, and nothing an agent can reach over MCP. What it does keep is what the agent reported back after sign-in — the account's label, plan and organisation, so the list has something to show. Never a login.

## Turning it on

It is off out of the box, and until you turn it on maiTerm does not go near your sign-in.

**Set up…** signs you in once and switches the feature on in the same step. Afterwards the pane shows a **Manage agent logins** toggle and the list of accounts you hold.

The toggle and the accounts are separate things on purpose:

- **Manage agent logins, off** — the accounts are kept, but nothing is applied. New tabs use your normal login. One click puts it back.
- **Clear setup** — the destructive one. It signs each account out, deletes its directory and turns the feature off.

## Adding a second account

This is the step with a trap in it, and the dialog says so before you hit it: **your browser is already signed in**. The provider reuses that session, so a second sign-in usually hands back the account you already have without ever asking who you are.

There are two ways through it, and the dialog offers whichever one your machine can actually do:

- **Sign in privately** — shown when a browser that can be told to open a private window is installed (Chrome, Brave, Edge, Chromium or Firefox). It opens the link in a fresh private window with no session to reuse. Your normal browser is never opened, so there is no signed-in tab to click by mistake.
- **Sign in and copy link** — shown when none of those is. It opens nothing and puts the link on your clipboard, for pasting into a private window yourself. Safari cannot be driven into a private window from outside, so a Safari-only machine gets this one.

Either way the sign-in link is also shown in the dialog with its own **Copy** button, so you can take it into any window you like.

If a sign-in comes back as an account you already hold, maiTerm refuses it and says which one rather than adding a duplicate row.

## The account list

Each account is a card, grouped by runtime, showing its plan, its organisation and when it was last verified. The active account's card carries a bar down its edge — accent-coloured when new tabs really launch under it, grey when it is active but **Manage agent logins** is off. The dot beside the name is green only on the account new tabs really launch under.

Inside each card sits that account's **SSH hosts** section, with a one-line summary of what it covers — *Every host*, *2 hosts*, *No hosts yet*, *Not set up*. It only reads as in use on the active account, because only the active account is ever sent to a host. The other cards keep their host settings, drawn with a dashed outline and marked as applying only while that account is active.

| Control | What it does |
|---|---|
| **Use** | Makes this the account new tabs launch under — SSH tabs included, on the hosts it covers |
| **Verify** | Reads back the identity this account currently resolves to |
| **Sign in again** | Shown on an account that has been signed out, whose login has expired or failed, or whose login is close to Claude's ~30-day limit. Signs it back in and keeps its SSH token and hosts, instead of removing it and adding it again. A sign-in that comes back as a different account is signed straight back out |
| **Remove** | Signs the account out, deletes its directory and forgets its SSH token. If it was active, another account becomes active — and that account's SSH host settings take effect |
| **SSH hosts → Set up…** | Mints this account's 1-year token — see [SSH hosts](#ssh-hosts) |
| **Use for local tabs** | Local tabs started under this account use its 1-year token instead of the browser login — see [below](#local-tabs-on-the-1-year-token). Off by default |
| **Use on every SSH host** | Sends the token to every host while this account is active |
| **Add host** | Names one host at a time instead |
| **Remove token** | Stops maiTerm handing the token out, and forgets every host that depended on it |
| **Add account…** | Another sign-in, with the duplicate-session warning above |
| **Clear setup** | Removes every account and turns the feature off |

## Verify, and why "signed in" isn't the answer

Credential resolution is a fall-through. A cloud-provider variable, an `ANTHROPIC_AUTH_TOKEN`, an `ANTHROPIC_API_KEY`, a long-lived OAuth token or an `apiKeyHelper` all rank *above* a subscription login — and every one of them answers with no account attached at all. So "signed in" stays true while the account you picked is not the one doing the work.

maiTerm strips every one of those variables out of the environment it hands a tab, so nothing a tab inherits can quietly outrank the account it was started as. The rungs it cannot strip are the ones that are not variables at all: `apiKeyHelper` and an `env` block, both keys in `settings.json` — which is deliberately shared into every account, so they apply inside all of them.

**Verify** is what tells you. It asks the agent — in the same environment a tab gets — who it actually resolves to, so it reports an identity rather than a green light. It says so out loud when all is well, and when it is not, it distinguishes the two cases that need different fixes: an account that is **signed out**, and one that is **resolving as something else** — naming what answered instead.

## Which account a tab uses

An account is an environment variable handed to the shell **when the tab starts**. A process's environment is fixed at exec, so nothing can move a running tab to a different account from outside.

So switching decides what *new* tabs use. Tabs already open keep the account they started with, and so does an agent already working in one.

There is no per-tab or per-workspace assignment behind this. One account per runtime is active at a time, and a tab reads it once, at spawn. Two accounts can be live together because each tab keeps what it started with. maiTerm notes which account a running shell started under — that is what [maiLink](/features/mailink/) shows beside a chat — but the note lasts only as long as that shell, so a tab that respawns later (a restart, a reload, a resumed workspace) comes back under whatever is active *then*.

### The switch checks the login first

Claude's browser login runs out after about 30 days, even on an account nobody has used in the meantime, and a tab that starts on an expired one stops at `/login`. So when you switch to an account whose login has expired, is signed out, recently failed to sign in or is close to that limit, the switch dialog says so before any tab is reloaded, with the fix beside it: **Use 1-year token for local tabs** when the account has a valid [1-year token](#local-tabs-on-the-1-year-token), **Sign in again…**, or **Mint 1-year token…** when it has none.

To move tabs across, respawn their shells — reloading a tab (`Cmd+Shift+R`) keeps its name, directory and scrollback and restarts the shell inside it. Switching accounts offers to do that for you at the granularity you think in: everything, one window, or one workspace.

Declining is a perfectly good answer, and often the right one. An agent mid-turn is interrupted by a reload, and your next new tab picks the account up anyway. Reloading a workspace you are not currently looking at is the one to think twice about: its tabs come back, but their shells do not start until you next open that workspace, so an agent running there stops now and is out of reach until you visit it. In practice, reload the workspace you are in and leave the rest.

## Nothing else about the tab changes

Relocating an agent's configuration directory relocates *everything* in it — hooks, skills, slash commands, permissions and MCP servers included. Left alone, that would mean a tab under a managed account quietly lost its maiTerm integration, its task tools and its own project history.

It doesn't. Those are shared into every account, so a tab running as one behaves exactly like a tab that isn't. It is a different login, not a different setup.

Folder trust is carried across too. Claude Code asks whether you trust a folder the first time it runs there, and records the answer per configuration directory; maiTerm copies every folder you've trusted under one account (or with no managed account at all) into the others, at launch and whenever you switch, so switching accounts doesn't bring the question back. Only a yes is copied: a folder no account trusts still asks.

One thing Claude Code itself gets wrong here: it is meant to write to its own memory without asking, but it misses that whenever its configuration directory runs through a link — which an account's always does — so every memory write would ask for permission, and auto mode would refuse it. The [Deshittification](/features/deshittification/) rule **Stop asking to write memory** approves those writes and nothing else, and it is on by default.

## SSH hosts

An SSH tab runs its agent on another machine, and that machine has its own single login slot. Left alone, a remote agent is whoever that host was last signed in as, no matter which account is active on your side.

You can have SSH tabs run as the active account instead. It is opt-in per account, from the **SSH hosts** section on its card, and it works differently from a local account in one way that matters: **here maiTerm does hold a credential.** A remote host cannot share your local sign-in, so the account needs a token of its own.

### Setting it up

**Set up…** has the agent mint that token — Claude Code's own `claude setup-token`, run in your browser the way sign-in is. The dialog lists what the token trades away (below) before anything is created, and offers the same private-window choice as adding an account, which matters even more here.

maiTerm stores the token in your system keychain under its own entry — the Keychain on macOS, the Secret Service on Linux. Never in its state file, and never reachable by an agent over MCP.

On macOS it goes in maiTerm's own protected part of the Keychain, kept on this Mac and never synced, and it stays readable while the screen is locked once you've unlocked the Mac after starting it up. That matters most when you're away from the desk: an SSH tab that reconnects while you work from [maiLink](/features/mailink/) still gets the account.

A token saved by a version before 3.26.0 stays in your login Keychain until you move it. **Preferences → Accounts** lists it under **Move saved credentials** with a **Move** button, and until then the account's card reads **Check Keychain access or move the saved item above.** macOS may ask once to allow it, and maiTerm checks the new copy before it removes the original. After the move an older version of maiTerm can't read the token and would need a new one. If restoring your SSH tabs needs a token that hasn't moved yet, the window asks first, **Before restoring SSH tabs**: **Move and continue**, or **Continue without moving**, in which case those tabs may come up on the host's own login until you move it and reopen them.

Then choose where it goes. Nothing is sent anywhere until you do one of these:

- **Use on every SSH host** — every SSH tab, while this account is the active one.
- **Add host** — one host at a time. Hosts are matched by name exactly as you type them after `ssh`, nothing is looked up: `nova` covers `ssh nova` and `ssh ews@nova`, but not `ssh nova.example.com`, even when both reach the same machine. `ews@nova` covers only `ssh ews@nova` — not another user on `nova`, and not `ssh -l ews nova`. Add each spelling you use.

### What happens when a tab connects

Only the **active** account is sent — switching accounts switches your SSH tabs along with your local ones, and as locally, a session already running keeps what it started with until you reload it.

When maiTerm starts an SSH session to a covered host — a new tab, a reload, a restored or resumed session — it first opens a separate, short-lived connection to that host and writes the token over it, into a file only your user can read in `~/.maiterm/tokens/`. The remote shell reads that file once and deletes it. The token never appears on a command line, in the terminal, in your scrollback or in your shell history, on either machine — only the file's path does.

An `ssh` you type yourself in a maiTerm tab gets the token too, delivered the same way once the session is up, as long as **Preferences → Claude Code → Enable IDE Integration over SSH** is on (it is by default). With that off, a typed `ssh` gets nothing.

A file that is written but never read — the `ssh` after it failed, say — stays on the host until the next covered connection there clears out anything older than ten minutes. On a host you never connect to again, that is never.

It also tells the agent which plan the account is on. A token on its own does not say, and that is not cosmetic: the plan decides which model the agent uses by default.

To check a session, run `/status` in the remote agent. **Auth token: CLAUDE_CODE_OAUTH_TOKEN** means it is running on the token maiTerm sent.

**Check it, because a wrong answer does not look wrong.** Whenever the token is missing, expired or not accepted, the tab does not fail — it comes up as whatever login the host already has, and the work is billed there. maiTerm sends a notification when it cannot *deliver* the token (unless notifications are off), once per account and reason rather than once per tab, so a reconnect of many tabs doesn't bring a flood of them, but it cannot see what happens on the host after that. A token past the year the card counts down is not sent at all — you get the same notification, telling you to mint a new one, instead of a session that quietly runs as someone else.

### Local tabs on the 1-year token

The same token can stand in for the browser login on this computer. Switch on **Use for local tabs** in the account's card (it needs a token that hasn't expired) and every local tab started under that account, while it is the active one, authenticates with the token: maiTerm reads it from the keychain and hands it to the tab's shell when the tab starts, as it does for an SSH host. Tabs already running keep what they started with.

That is for the account whose tabs you restore or reload weeks later: a browser login expires after about 30 days whether or not it was used, the token lasts a year. The trade-offs are the token's, below — local MCP servers and hooks work as usual, Remote Control and claude.ai connectors don't. If the token expires or its mint was never recorded, local tabs fall back to the browser login, and the card says so. **Verify** checks the token itself while this is on.

### What the token trades away

- **It bills your subscription, not API credits** — the same plan the account already has.
- **It is narrower than a sign-in.** Model requests and MCP servers — maiTerm's own included — work normally, but Remote Control sessions and claude.ai connectors do not, and `--bare` sessions ignore the token. A host that needs those should be signed in on its own instead.
- **It lasts a year and does not rotate.** The card counts it down and warns in the last 30 days.
- **Removing it in maiTerm does not revoke it.** **Remove token** stops maiTerm handing it out; a session already running with it keeps working. To revoke it, delete it on claude.ai under **Settings → Claude Code → Authorization tokens**. Every entry there is labelled "Claude Code", so match it by when it was connected: the account card shows when the token was minted.
- **maiTerm cannot tell which account a token belongs to.** A token carries no profile, so the agent reports no email for it. The browser window you approve in decides — which is why the dialog steers you to a private one.
- **On the host, it is as private as that user's processes.** Anyone who can read the environment of your remote shell can read the token.
- **Named hosts are the only record of where it went.** With **Use on every SSH host** on, there is no such list.

## Limits worth knowing

- **macOS and Linux.** Linux support is new and hasn't been tested on a real machine yet. Not on Windows yet: the Windows build cannot create an account directory without elevation, and the whole flow hasn't been run on a real Windows machine, so the pane says the feature is not available there and offers no way to set it up, rather than letting you finish a setup that tabs would ignore.
- **SSH hosts need key-based login.** The token travels over its own connection, which cannot answer a password or passphrase prompt. A host you can only reach by typing a password gets a notification instead of the account.
- **SSH hosts need a POSIX login shell.** The token is picked up with `.`, which bash, zsh, sh, dash and ksh understand. A remote user whose login shell is csh or tcsh gets the file read and deleted without the token ever being set.
- **SSH hosts need a keychain here.** A Linux machine with no Secret Service running — a headless box, say — has nowhere safe to keep the token, and setting one up fails there.
- **Claude Code today.** The other runtimes are named in the sign-in dialog as not yet available, rather than half-wired.
- **A key your own shell exports is still a key.** maiTerm cleans the environment it starts a tab in, but your shell profile runs afterwards, inside the tab, and Verify — which asks from outside your shell — will not see what it exports. For an `ANTHROPIC_API_KEY` there, the [Deshittification](/features/deshittification/) rule **Never offer my shell's API key** (on by default) records a No to that key in every account, so an interactive Claude Code session uses the account instead of asking to bill the key. With the rule off, Claude Code asks, and a yes bills the key.
- **Not for managed machines.** This is a solo and small-team feature. Where an administrator has set a login policy, working around it is not something maiTerm should automate.
