# Codex integration review

## Native Codex status line

Use `$maiterm-statusline` for a preview, or `$maiterm-statusline apply` to save
the preset. The session-only command is
`/statusline current-dir git-branch model-with-reasoning context-used`.
The preview uses example values. It omits cumulative `used-tokens` so the
context percentage is the only usage figure.

Local registration and the remote SSH setup shell each use their own
`${CODEX_HOME:-$HOME/.codex}/skills/maiterm-statusline`. A remote override
must be visible to the non-interactive setup shell. The other SSH artifacts
still use their existing locations. Local cleanup leaves the skill in place
while another instance is live. SSH disconnects leave shared files installed.
Run `python3 -I "${CODEX_HOME:-$HOME/.codex}/skills/maiterm-statusline/setup.py" --remove-skill`
on a remote host for explicit cleanup. Neither cleanup resets the user's
preference. A later connection can install the skill again.

Managed upgrades use atomic directory exchange on supported macOS and Linux
filesystems. If exchange is unavailable, the existing version stays in place.
To refresh it, remove the managed skill as above and reconnect. Local instances
share a persistent empty lock file in the skills directory. A failed rollback
reports the hidden staging path so any concurrent edits can be recovered.

Codex CLI 0.177.3 found the skill via `skills/list` in default and custom
homes. The helper reads the user layer's version and writes a single key
through `config/value/write`. Run `python3 scripts/test-codex-statusline.py`
to check preview, repeat application and malformed TOML with the installed CLI.

## Local integration update, 2026-12-12

Set `CODEX_HOME` in maiTerm's environment before starting the app. Local registration,
hook repair and cleanup, MCP proxy operations, Agent Defaults, project relocation and
rollout lookup use this directory. An unset or empty value selects `~/.codex`. A shell
override made after starting maiTerm cannot redirect the running app's file readers.
SSH setup still uses the remote host's paths.

Overlord now reads three more signals from the available Codex rollout tail.

- Commit rules use the timestamp of a matching tool result with Git's new commit
  confirmation. A failed push can follow a successful commit. Quiet commits without
  confirmation may be missed. Polling sees only the newest confirmed commit per tab.
- The latest valid `update_plan` snapshot feeds the board. An empty plan closes live
  imports. Steps match by normalized title, so renaming one retires the old import and
  creates another. Manual and agent-created rows keep their owners and statuses.
- A completed `compacted` record newer than the directive and its baseline releases
  the context wait even while usage is stale. Low context usage still works independently.

Isolated tests covered both local homes, hook repair and cleanup. A separate Tauri
backend with temporary app data and a custom Codex home ran Codex CLI 0.177.3
through `exec` and `exec resume`. Both MCP connections and the real command hooks
bound the same tab. The same thread and rollout reported 1,234 then 2,345 tokens
from a loopback model fixture. Each exit cleared the session. The check used
invocation-only hook trust and did not exercise the interactive trust dialog.

### Local tab coordination

The December 12 live test used the default Codex home. The original tab received
one Mesh message. Its bridged fork registered a distinct conversation and received
one direct message before reload and one after. Reload replaced the tab handle
and retained the fork's conversation ID. The old handle disappeared from Mesh
and the session registry. Each direct message received one reply. Claude and agy
peers stayed visible throughout the test. Only the temporary Codex tabs received
test messages.

### maiLink approval verification

During automatic review on December 12, APNs accepted permission notifications for
the test tab at 11:32:48 and 11:33:34 Costa Rica time. The watcher returned the tab
to active at 11:33:35. Quoted approval text was visible in tool output. An Alacritty
fixture confirmed that a quoted header alone passed the old overlay check. This can
explain the notifications, though the logs do not record the exact matching row.

The same fixture confirmed that scrolling away from a live prompt keeps it detectable,
scrolling back to a resolved prompt does not revive it, and clearing the screen after
a simulated denial removes the match. The live-screen change in `38eaff4c` covers
scrolling. The detector now also requires a numbered menu with one focused row
and the correct footer at the bottom of the live screen. Command approvals use
Yes and No with a confirmation footer. Connector approvals use the Allow row's
description, a cancellation or decline row and a submission footer. The hook,
watcher, card and response guard all use the same detector.

Codex CLI 0.177.3 PTY captures at 38 and 98 columns covered wrapping, moving the
selection and cancelling. Recheck both menu types when upgrading Codex. Partial
menus and unknown layouts fail closed. A complete copy of the controls at the
bottom of the live screen can still look like a real menu to a text reader.

The response check found that Codex 0.177.3 ignored `y`, `a` and `n` on a two-row
MCP form. In an isolated CLI test, selecting row 1 invoked the dummy tool even
with row 2 highlighted. Row 2 cancelled. For a command, `y` and `n` worked, while
the offered prefix grant took `p` and ignored `a`. maiLink now echoes the live
choices through the existing label protocol. The desktop checks the label again
before sending one key. A stale choice cannot turn into a broader grant.

On a paired phone, approve one harmless manual request and deny another while the
desktop is scrolled back. Check that each card clears, that only the approved command
runs, and that automatic decisions leave no actionable card.

### Codex telemetry over SSH

On December 12, the first launch on `ews@nova` registered MCP, then the startup
hook supplied the session ID, model and remote working directory. The first reload
ran the CLI updater from 0.161.0 to 0.177.3 and exited. A second reload displayed
the saved conversation, but the new tab had no MCP session. Its tunnel used 28636
while the config and hook shim still specified 28637. All six integration files
were verified against the pre-test backup after restoration.

The setup cache now invalidates earlier Codex writes for another spelling of the
same SSH destination. A regression test covers switching between `ews@nova` and
`-x -C ews@nova` on different ports. The rebuilt app passed that live retest.
Launch used 28638 and reload used 28637. The production MCP URL and all nine
hook commands followed the port change. Both tabs retained normal scrollback.
The replacement tab held the original conversation ID and the old tab had no
session. The operator saw the hook trust dialog on both launches. All six
integration files were restored and compared with their backups.

The subsequent fix removes the port from the hook commands. On the next build,
allow for one review of the changed commands. Reload with a different tunnel
port and verify that Codex keeps the same trusted definitions and SessionStart
reaches the replacement tab. Verify the port in the MCP URL and hook traffic,
since it no longer appears in hooks.json.
Separate PTY checks on the host used temporary homes and the SSH settings writer.
On both fresh launch and resume with a synthetic saved message, Codex 0.177.3
entered the alternate screen once with Fullscreen and zero times with Scrollback.

The MCP connection identifies the remote tab through `x-maiterm-tab`. An initial
`mcp-<tab>` session is provisional. Check the hook-reported conversation ID after
the first turn and again after reconnecting. Reload changes the tab ID and should
retain the conversation ID. Hook events can supply working directory, model, agent
state and tool activity independently of the rollout file.

The SSH transcript mirror covers Claude and agy. Codex rollouts stay on the remote
host. With no local rollout, maiLink can show a live terminal snapshot while the PTY
exists. It cannot reconstruct individual turns from that snapshot. The local rollout
reader also lacks the remote token counts, commit and compaction timestamps, and
`update_plan` steps used by Overlord and the task importer. Direct MCP task updates
do not depend on transcript mirroring.

## September review

Reviewed 2026-09-07 against the repository, installed `codex-cli 0.153.4`, official
documentation, and project memory. **All seven findings were addressed the same day.** Each
section below now records what was verified, what changed, and what is still unproven — the
last part matters most, because almost none of this was exercised live.

Implementation progress belongs in maiTerm's **Codex integration follow-up** workstream;
this document records evidence and acceptance criteria, not a second task board.

Two things here are durable reference rather than history, and are worth reading before
touching Codex integration again:

- The **captured hook trace** in C7 — the authoritative event order and payload shapes for
  codex-cli 0.153.4, including that `PermissionRequest` fires before the approval flow decides
  and carries no `tool_use_id`.
- The **URL-expansion probe** in C1 — Codex does not expand `${VAR}` in an MCP `url`, so the
  Claude "every instance writes identical bytes" trick is unavailable, and the MCP entry stays
  per-instance.

## Findings and acceptance criteria

### C1. Shared configuration and hook trust — HOOKS FIXED 2026-09-07, MCP entry cannot be shared

**Verified first, because the review said to.** Codex does **not** expand `${VAR}` in an MCP
`url`. Probed with an isolated `CODEX_HOME` against a live maiTerm server: a literal correct
port reports `Auth: Unsupported` (it connected; the column is about MCP auth negotiation, and a
deliberately wrong token reports the same), while a literal dead port reports `Auth: Unknown` —
and both `${MAITERM_PORT}` entries report `Unknown`, i.e. no connection. So the Claude solution,
where every instance writes identical bytes because the URL names no port, **is not available
for Codex**. `env_http_headers` working for `x-maiterm-tab` never implied URL expansion, exactly
as the review warned.

**Fixed: the hook definition.** This was the part that actually broke things. The auth token was
baked into the hook command, so every maiTerm launch produced a new definition, Codex marked it
untrusted, and the hooks silently stopped running while the JSON merge kept reporting success.
The local and SSH command is now `bash "<shim>"`, with the shim reading
`$MAITERM_AUTH` / `$MAITERM_PORT` / `$MAITERM_TAB_ID` from the process, falling back to
`~/.aiterm`. `MAITERM_AUTH` is now exported into local PTYs alongside the other two. Because the
definition is identical for every instance and every launch, dev and prod share one trusted
entry. SSH previously passed the tunnel port as `$1`. Port changes on reload
changed every hook definition and triggered another trust review.

The SSH installer records the tunnel port and fingerprints of the remote host
and instance token in the shim. The host check uses the host name and boot ID,
plus the network namespace on Linux. A tunnel can move while an interactive
shell keeps its previous exports. When ports differ, the shim uses Python 3
in isolated mode to check the host and fingerprint before correcting the port.
Without a boot ID the shim keeps live ports unchanged and skips saved fallback identities. A complete live
environment belonging to another instance keeps its own port. An environment
loaded from `~/.aiterm` must match both the installing instance and port.
Only a complete live environment can follow a moved port. A shared account
still cannot identify an environment-free process if a different tab or
instance owns both the installed shim and the fallback file. If the fingerprint
cannot be checked when needed, the hook skips delivery. The ordinary path
with matching ports and a complete environment needs no Python process.

`reassert_if_drifted` is implemented now that re-asserting cannot invalidate trust — the merge is
idempotent, so an unchanged file is compared and not written. `unregister` finally uses its
`port` argument: it leaves the shared hooks and shim alone while `another_maiterm_is_live(port)`,
so quitting one instance no longer strips them from under the other.

**SSH MCP routing.** On December 15, Codex on `ews@nova` retried two closed
ports from the shared config while the SSH forward was healthy on a third port.
The setup cache remembered a successful installation, so opening another tab
did not repair the changed files.

For interactive Codex, resume and fork, the SSH launcher supplies a process-local
`-c` override for the login's maiTerm server. Before passing a URL to Codex,
the launcher checks the tab's `MAITERM_PORT` and then the most recently
installed port. Each probe sends a fresh random challenge to a loopback
listener without any credentials. The response must match the instance's
token and server name. A healthy original route wins even when another SSH
connection from the same computer updated the shared files.

The launcher asks `codex mcp get <name> --json` about each of the two
reserved names, `maiterm` and `maiterm-dev`, with the launch profile and
working directory. The probe runs in the selected directory because
`mcp get` accepts `-C` but still reads the invoking project's settings.
The probes resolve a relative `CODEX_HOME` and relative or empty PATH
components against the original launch directory, including for helpers
such as `timeout`. The interactive CLI keeps its original environment
for both settings. If the launch directory
contains a colon, the launcher cannot encode a relative component as an
absolute PATH entry and stops before changing directories.
A stdio command keeps its transport. An absent entry can be supplied for
the verified server. A failed or timed-out lookup disables that entry
for this launch. The other HTTP entry is disabled even if it predates
tab headers. Codex requires a transport even for a disabled entry. The
launcher supplies an inert loopback URL only for an absent entry. If a
lookup fails, it checks whether Codex can validate the disabled entry
using a separate `mcp get` on a validation name with the same profile.
If both probes fail to establish whether the entry
exists, Codex may reject a missing transport. No lookup output is logged.

Codex reads the selected server's authorization and tab headers from the
environment. The launcher places individual field overrides after user
options and before any literal prompt delimiter, preserving explicit
tool restrictions and disabled servers. If the effective transport has
extra credentials, header helpers or unrelated headers, the launcher
disables that MCP entry for this process and warns instead of forwarding
those settings to a new destination. Verified hooks remain available.
If neither listener verifies, the
launcher warns and sets `MAITERM_CODEX_ROUTE=unavailable`. Both copies of
the hook drain stdin and skip delivery in that state, even with a saved
`~/.aiterm` environment.

SSH integration requires Python 3.6 or later. Without it, setup replaces
an existing hook with a recovery hook. Verified sessions on another host
sharing the home may still have Python. At delivery, the hook challenges
the session port and then the previous stamped port, if any. It skips
delivery without a valid proof or a complete verified launch environment.
It never uses saved credentials. Setup removes the hook if hooks are off.
It installs the guarded shell launchers and returns a failure so setup can retry.
The launcher checks again on the interactive PATH. Without a verifier it
starts Codex with both maiTerm HTTP servers disabled and skips hook delivery.
Older clients that do not set
`MAITERM_CODEX_VERIFY` continue to use their previous installation behavior.
The shared config remains a fallback for direct CLI calls outside the wrapper.
An older client replacing the launcher or hook can still undo the fix.

In a test with two isolated loopback endpoints and current-format entries,
Codex CLI 0.177.4 sent initialization and tool discovery only to the selected
server. The environment token overrode a stale literal header.
A synthetic resume on the SSH host restored
the saved turn. A separate SessionStart probe verified the hook route. Two
simultaneous CLI processes sharing a home received their own development
and release endpoints, tokens and tab IDs.

Follow-up isolation tests included a UTF-8 byte order mark, a legacy
development token, and a stale command-line URL. Fresh launch, resume and
fork reached only the verified endpoint. A simulated SessionStart using
the launch environment reached the same tab. With the wrong token or a
failed interpreter check, resume restored the saved message with no MCP
or hook traffic. The remote resume used a disposable home and synthetic
listeners on `ews@nova`. These tests do not exercise a deployed build's
first-login timing or the user's hook trust settings.

**Follow-up verification after review of `0c1c6487`**

With Codex 0.177.4, a named profile loaded for absent, stdio and HTTP
entries with and without Python, including simulated lookup timeouts.
The shell fallback reads the JSON transport tag separately from warnings.
An enabled stdio command retained its disabled tool list. An unreadable
entry stayed disabled on timeout. With a synthetic Claude IDE header and
bearer setting, resume restored the turn and only the verified hook ran.
The separate SSH installer still replaces saved HTTP tables, which can
remove user restrictions independently of the launcher's CLI overrides.

**Recovery hook verification after review of `aee36367`**

The recovery hook now sends the event over the connection that proved
ownership. It disables automatic reconnects and skips delivery if the
proof closes the connection. A loopback test checked the client address
and port for both requests, including after a tunnel move. A closed proof
connection produced no POST. Losing the response after the server received
the event produced no retry, even with another valid port available.
A single deadline covers verification and delivery. The installer derives
it from each event's registered timeout, reserving one second for startup
and the reply. Interrupt and SessionEnd get two seconds, other events four.
A disposable resume on `ews@nova` also verified that the simulated
SessionStart used the same connection. The ordinary Bash hook's proxy
settings and the fallback port after partial setup are separate follow-ups.

**Known regression, accepted:** on a remote where the Codex bridge is enabled but the Claude one
is not, nothing writes `~/.aiterm`, so an env-less shell (tmux, `su`) has no `$MAITERM_AUTH` and
its hooks no longer authenticate. They used to, via the baked token. A stable trusted definition
is worth more than that case, and `claude_code_ide_ssh` is on by default.

**Original finding, kept for the record:**

`CodexRegistrar` uses distinct MCP names for dev/prod, but one `agent-hook.sh`, one
prompt, and one matching hook group per event. Installation replaces the group's
token; unregister ignores its port/auth arguments and removes shared hooks/shim.
Both MCP names were present locally during review. Remote Codex setup also bakes
the tunnel port/token into per-account files, so contention extends across machines.

Every local startup generates a fresh auth token and embeds it in the hook command.
Codex trusts the exact hook definition: changing it requires renewed review. A
successful JSON merge therefore does not establish that hooks will execute.
See [OpenAI hook trust documentation](https://learn.chatgpt.com/docs/hooks#review-and-trust-hooks).

Prefer stable shared hook commands resolving credentials and routing from the
owning process. Verify Codex's URL capabilities before selecting a shared MCP
configuration solution; `env_http_headers` support does not prove URL expansion.
Cleanup must preserve other live instances. Retain the existing identity guards;
never solve an absent identity by assigning the active tab or an arbitrary sibling.
The `~/.aiterm` sole-tab gate currently sees only this instance's bridges.

Verify local dev/prod coexistence, quitting either instance, repeated restarts after
trusting hooks, and two machines bridging the same remote account. Do not default
to relocating the entire Codex home or adding repeated config rewrites.

### C2. Startup instructions are missing from the Codex hook — FIXED 2026-09-07

`agent-hook.sh` did not request `prime=1`, discarded the HTTP response, and returned `{}`.
Session registration happened, but the task/Overlord text from `session_priming_text()` never
reached Codex. `codex_prompt_body()` also still instructed unconditional `initSession`.

The shim now asks for `prime=1&format=codex` on SessionStart only, matched on the raw payload
(this runs on every hook of every turn, and jq/python are not guaranteed on a remote). The
server returns the shared priming text already wrapped in Codex's documented
`hookSpecificOutput.additionalContext` shape — deliberately server-side, since wrapping a
multi-line string with quotes in it would mean JSON-escaping by hand in bash. Other events keep
discarding their response and answering `{}`, and an unreachable server, unknown tab or timeout
all fall back to `{}`, so a broken maiTerm degrades to "no priming" rather than a malformed hook
reply. The installed prompt now describes `initSession` as repair-only, matching the MCP
`instructions` and the Claude skill.

Not verified: that a fresh and a resumed Codex session actually *show* the instructions in
context. The shim's fail-safe behaviour is tested by executing the shipped script; the delivery
itself is on Codex's side of the boundary. Compaction source matching (`source: "compact"`)
is untested — Codex re-runs SessionStart hooks after a compaction, so priming should re-arrive,
but that was not exercised.

### C3. Ineffective settings — FIXED 2026-09-07

`install()` ignored `codex_hooks`, and so did the SSH path (`sshMcpBridge.svelte.ts` gated the
remote Codex setup on `codexIde && codexIdeSsh` alone), so a disabled hooks toggle still
installed hooks on every bridged remote. `codex_hooks_bypass_trust` was persisted and read by
nothing. Those two were the only dead Codex controls — `codex_ide_ssh` and `codex_auto_resume`
are honored — which is exactly what made the group read as working.

Both paths honor `codex_hooks` now, and the OFF branch REMOVES our entries rather than skipping
the write: a toggle the user turns off has to stop Codex reporting, not just stop being
refreshed. Local removal is shared with `unregister`; the remote gets `CODEX_HOOKS_STRIP_PY`,
which takes out only `agent-hook.sh` entries, drops event keys it empties, and leaves a file it
cannot parse alone.

`codex_hooks_bypass_trust` now adds `--dangerously-bypass-hook-trust` to the launch maiTerm
builds, through `resumeCommandFor()` so every call site picks it up. Gated on `codex_hooks` too,
since bypassing trust for hooks that are not installed is meaningless, and it can only ever
affect a launch maiTerm builds — never a `codex` the user starts by hand. It stays opt-in and is
not the remedy for changing definitions; C1 is.

The Preferences copy claiming Codex is "opt-in and disabled by default" is corrected.

### C4. Configuration preservation — FIXED 2026-09-07

All four defects were in what the code DOES to a real file, so all four now have tests that
execute the shipped code against one rather than reading it. `put_codex_mcp_entry` uses
`as_table_like_mut`, accepting and preserving either TOML representation, and refuses (without
writing) a non-table `mcp_servers`. `read_json` reports malformed JSON instead of calling it
absent, logged at error level. `CODEX_TOML_MERGE_PY` recognises whitespace, a trailing comment
and a quoted key, and refuses before writing unless exactly one declaration would result.
`CODEX_HOOKS_MERGE_PY` distinguishes a missing file (start fresh) from an unparseable one
(refuse on stderr). No new remote dependency: still line-based, still no `tomllib`.

**Original finding:**

- Local `put_codex_mcp_entry()` panics for valid inline parent or child TOML tables.
  Accept both representations, preserving unrelated settings and comments.
- `read_json()` treats malformed hooks JSON as absent, allowing installation to
  overwrite user hooks. Return a visible parse error and leave the file intact.
- Remote `CODEX_HOOKS_MERGE_PY` fails the same way and is worse: it falls back to an
  empty document on any read error and then rewrites the whole file, so a malformed
  remote `~/.codex/hooks.json` loses every user hook, not just our event groups. Both
  merges need the same refusal, not just the local one.
- Remote `CODEX_TOML_MERGE_PY` matches only an exact header line. A valid
  `[mcp_servers.maiterm] # comment` survives and receives a duplicate table on setup.
  Preserve comments and supported table forms; refuse an unsafe merge before writing.

The documented nova test host runs Python older than 3.11. Do not introduce a
remote `tomllib`/`tomli_w` dependency or require a Python upgrade for this fix.
Prefer a focused compatible merge fix; if parsing is moved locally, preserve the
same remote round-trip and user-config safety requirements.

### C5. Lifecycle completion — FIXED 2026-09-07

`Interrupt` and `SessionEnd` are registered, with the per-event 3s timeout Codex caps them at
(registering them at our usual 5s would be rejected). `Interrupt` has its own `HookPhase` and
cancels everything the turn was waiting on — the approval gate C7 files, the tool in flight, any
open ask — and is deliberately NOT treated as a `Stop`: no turn completed, so `finished_a_turn`
stays unset and the tab does not become an unread result. The frontend mirror follows and marks
the tab read, since the human who pressed Esc is looking straight at it.

Not exercised live: a real interrupt, a real session end, and the queued-delivery behaviour
after each.

**Original finding:**

The registrar omits `Interrupt` and `SessionEnd`; the normalizer also ignores
`Interrupt`. Current [Codex hook documentation](https://learn.chatgpt.com/docs/hooks)
supports both, and the C7 trace observed `SessionEnd` firing for real (alongside `Stop`
and `UserPromptSubmit`), so this is a registration gap, not a runtime limitation.
C7's approval clearing depends on it: until `Interrupt` is registered, an interrupted
turn's approvals clear at the following `Stop` rather than at the interrupt. Handle interruption without leaving active/permission state behind;
add termination coverage while retaining process-based cleanup for crashes and
missing hooks. Use each event's supported timeout (Interrupt/SessionEnd cap at 3s),
not the existing general 5s timeout blindly.

Verify state and queued-delivery behavior after interrupt, normal exit, forced
process exit, and restart. A tool-name expiry timer does not clear activity state.

### C6. Fork and session ownership — WIRED 2026-09-07, not exercised live

Installed `codex fork --help` confirms `codex fork SESSION_ID`. maiTerm disabled the
capability in its descriptors/adapter, and contested auto-resume returned early for Codex
because the whole model was Claude's appendable flag.

Fork is now a per-runtime spec (`resume.ts`) rather than a flag: Claude appends
`--fork-session`, Codex swaps the `resume` verb for `fork`. `supportsFork` /
`buildForkCommand` / `isForkCommand` / `toForkCommand` all read from it, and the three separate
declarations (TS adapter, TS descriptor, Rust `CODEX_DESC`) agree.

Against the review's requirements: session-ID copying on duplicate/reload is untouched;
`forkResumeIfContested` now produces `codex fork <sid>` when a second tab claims the same
session; `handleEnableAutoResume` recognises that as a fork command and drops it, so the tab
resumes its OWN new id (set from the SessionStart hook) rather than re-forking the original on
every restore. The bridge's tool-capable handshake is preserved by asking a Codex fork to call
`initSession` once — the only signal that proves up + on this instance + tool-capable. A latent
trap was fixed on the way: the Gemini adapter spread Codex's, so enabling Codex fork would have
silently handed Gemini a `codex fork` command.

**Not exercised live.** Unit-tested only (`src/lib/agents/resume.test.ts`). Nobody has run the
picker against a real Codex session, so the fork spawn, the handshake and the first
post-fork resume are unverified end to end.

### C7. Auto-resolved approvals remain answerable in maiLink — FIXED 2026-09-07

User-observed on 2026-09-07: Codex's current automatic approval reviewer resolves a
permission request, but maiLink still asks the human to answer it.

**Verified before fixing** (logging hooks on an isolated `CODEX_HOME`, codex-cli 0.153.4,
plus the [hooks reference](https://learn.chatgpt.com/docs/hooks)). One gated Bash call:

```
SessionStart → UserPromptSubmit → PreToolUse(tool_use_id=exec-9244…)
             → PermissionRequest(no tool_use_id) → PostToolUse(exec-9244…) → Stop → SessionEnd
```

- `PermissionRequest` fires *before* the approval flow decides anything, and the hook may
  itself allow/deny/decline. maiTerm returns `{}`, so automatic review then settles it. The
  hook never meant "the human must act" — the root error was mapping it to Claude's
  `permission_prompt` Notification at all.
- `PermissionRequest` carries **no** `tool_use_id`; `PreToolUse` and `PostToolUse` carry the
  same one. `tool_input.description` on the request is Codex's own reason for asking.
- No hook fires when a request is denied or auto-resolved. Approve ⇒ the tool runs ⇒
  `PostToolUse`. Deny ⇒ nothing at all.
- Guardian review took 6.2s; maiTerm sat in `WaitingPermission` throughout and beyond.
- `Stop`, `UserPromptSubmit` and `SessionEnd` all fire for Codex (bears on C5).

**Fixed in `ea5efec` + `224910a`.** `PermissionRequest` has its own `HookPhase` and files a
`PendingApproval` bound to the `tool_use_id` of the matching preceding `PreToolUse`;
`PostToolUse` retires exactly that one, so a gate held for a parallel tool survives an
unrelated completion. `Stop`/`UserPromptSubmit`/a new `turn_id` drop the rest, which is the
backstop for a denial. The session leaves `WaitingPermission` only when nothing is
outstanding, and only for Codex. Respondability is corroborated against the tab's live
viewport (`codex_approval_overlay_open`, failing closed) both when the card is built and
again inside `respond_to_prompt` before injecting; prompt ids became `p_<tab>_<seq>`.
`PostToolUse` carries `approvals_open` so the frontend mirror stops disagreeing with Rust.

**Residual, deliberately not chased:** Codex reports a denial through no hook, and the
overlay text lingers for a redraw, so for a moment after a denial the viewport check still
reads true. The per-request prompt id stops that window answering a *later* approval, and the
turn-boundary clear closes the window itself.

**Overlay detection is a maintenance liability, and already bit once.** It matches seven header
fragments read out of the 0.153.4 binary, three of them parameterized (`… send input to terminal
{name}?`, `Do you want to approve network access to "{host}"?`, `{tool} needs your approval.`).
The first pass listed only four and missed those three, which turned a live network-access or
named-terminal approval into one the phone refuses to answer — a REGRESSION, since before the
gate every approval was answerable. A Codex TUI rewording does the same thing silently. If this
recurs, capture the new controls before adjusting the detector. Automatic review
can leave a pending request while ordinary tool output is on screen.

Original source-confirmed state mismatch, kept for the record:
- `normalize_hook_event()` maps every Codex `PermissionRequest` to a human-facing
  permission notification; the handler sets Rust `AgentSessionState::WaitingPermission`.
  An approval request does not establish that the human must act: automatic review
  or another hook may decide it.
- Rust `HookPhase::ToolPost` clears the tool fields but resets `WaitingPermission`
  only for `AskUserQuestion`. Completion of an approved Codex tool leaves it set.
- The frontend PostToolUse listener unconditionally changes its mirror to active,
  so the desktop and Rust state can disagree.
- maiLink's `build_chat_detail()` builds a respondable permission card from the
  Rust state alone. `current_prompt()` also accepts that stale state, and permission
  IDs are only `p_<tab_id>`, not specific to an approval request.

Acceptance as met: automatic allow retires the approval on its own `PostToolUse`; automatic
deny and manual deny fall to the turn boundary; a manual approval retires like any other.
No timer is involved and automatic review is untouched. Parallel approvals are independent
(`post_tool_use_retires_only_the_approval_it_belongs_to`,
`a_bound_approval_is_never_retired_by_the_fallback`), and clearing does not wait for an
unrelated tool or for `Stop`. Unit coverage lives in `claude_code::server::tests` and
`mailink::tests`; 208 Rust and 113 Vitest tests pass.

Still open on this finding: **interrupt is not covered end to end**, because the registrar
does not install Codex's `Interrupt` hook at all — that is C5. Until it lands, an interrupted
turn's approvals clear at the following `Stop` rather than at the interrupt. **The live
phone-side flow was not exercised**; the fix is verified by unit tests, the captured hook
trace, and source reading, and per project rule that is not evidence the phone flow works.

## Constraints from project history

- `x-maiterm-tab` identifies the tab on MCP requests; SessionStart supplies the
  session link. `initSession` repairs identity and is not a routine startup step.
- Stable shared remote config is the current direction. The September 2
  ControlPersist diagnosis supersedes the earlier claim that sibling accounts were
  the dominant cause of port churn; per-instance config roots remain a fallback.
- maiTerm owns task state through MCP. Do not add a Codex rollout task-store mirror.
- Native questions/permissions are the human-attention path. Verify phone flows
  end to end; do not introduce a designed "go to desktop" fallback or status-note channel.
- Keep fixes proportional to the small user base. Rewritten-on-spawn state generally
  needs a clean replacement, not dual-write migration machinery.
- SSH transcript mirroring covered Claude at the time of this review. It now also
  covers agy. Codex still uses the snapshot fallback described above.

## Verification recorded

- Codex hook order and payload schema captured live from codex-cli 0.153.4: logging command
  hooks under an isolated `CODEX_HOME`, one `codex exec` triggering a sandbox escalation.
  That trace is quoted in C7 and is the basis of its fix.
- MCP `url` env expansion probed against a live maiTerm server from an isolated `CODEX_HOME`,
  with a dead-port and a wrong-token control to make the `Auth` column readable. Quoted in C1.
- After all seven fixes: 222 Rust lib tests, 126 Vitest, `npm run check` 0 errors.
- `cargo test --lib codex --offline`: 18 passed.
- Related Vitest suites (`agentDelivery`, `autoResumeContext`, `sshCommand`): 22 passed.
- Executing the actual local TOML helper in isolation reproduced both inline-table panics.
- Executing the actual remote merge snippet against in-memory files reproduced
  duplicate table declarations for a commented header.
- **Live SSH workflows, hook trust across restarts, interruption, the phone permission flow,
  and the Codex fork picker were not exercised.** Unit-test success is not evidence those work,
  and most of what changed here lives on the other side of that boundary. The highest-value
  manual checks, in order: (1) restart maiTerm twice and confirm Codex hooks still fire without
  a new `/hooks` trust prompt (C1); (2) answer a Codex approval from the phone, and confirm an
  auto-approved one stops being answerable (C7); (3) bridge two Codex tabs via the picker (C6);
  (4) run the SSH bridge against `ews@nova` (C1/C3/C4).

Use `ews@nova` for subsequent SSH verification. Back up and restore its Codex
configuration and remove test artifacts. The review itself changed no runtime behavior.

## Follow-up: codex-cli 0.172.0 shared app-server daemon (2026-11-26)

`codex-cli 0.172.0` enabled `features.daemon_auto_start = true` (`stable`) by default.
Interactive `codex` (and `codex resume` / `codex fork`) now attaches to a single shared
background daemon (`~/.codex/app-server-control/app-server-control.sock`) unless `--no-daemon`
is passed.

Source inspection of `codex-rust-v0.172.0` and live probes confirmed:
- Both MCP `env_http_headers` (`x-maiterm-tab = "MAITERM_TAB_ID"`) and command hooks
  (`agent-hook.sh` reading `MAITERM_PORT` / `MAITERM_AUTH` / `MAITERM_TAB_ID`) resolve against
  the **daemon's** process environment, not the connecting TUI tab's environment.
- After a maiTerm restart, a pre-existing daemon keeps the dead `MAITERM_PORT` / `MAITERM_AUTH`
  and stale `MAITERM_TAB_ID` of whichever tab originally spawned it — hooks silently fail with
  `Connection refused` and MCP sends the wrong tab ID. Even without a restart, every Codex tab
  collides on the daemon's single `MAITERM_TAB_ID`.
- `[features] daemon_auto_start = false` is not sufficient by itself: Codex still attaches to
  an already-running daemon (`existing_daemon`) unless `--no-daemon` is passed.
- **Additional 0.172.0 checks verified live**:
  - All nine existing `[hooks.state.*.trusted_hash]` entries remain accepted without
    `--dangerously-bypass-hook-trust`.
  - The live command-approval overlay (`Would you like to run the following command?`) still
    matches `codex_approval_overlay_open`.
  - An empty interactive TUI connects MCP (`initialize` + `tools/list` with `x-maiterm-tab`)
    immediately on boot, while `SessionStart` arrives on the first turn.

**Fix:**
- Local and SSH interactive shells inside maiTerm route `codex` through a POSIX launcher
  (`src-tauri/resources/codex/launch.sh`) that probes `command codex --help` for `--no-daemon`
  at launch (so older CLIs without `--no-daemon` pass through untouched) and prepends
  `--no-daemon` for interactive / `resume` / `fork` invocations while leaving non-TUI
  subcommands (`exec`, `mcp`, `app-server`, `queue`, etc.) untouched.
- `server.rs` seeds an idle `Codex` session on `MCP initialize` (matching `Agy`, dropped and
  replaced as soon as `SessionStart` delivers the real thread UUID) and logs `tab=` on
  `MCP initialize` so stale/missing `x-maiterm-tab` headers are visible in `aiterm.log`.

## Live verification with mesh peer `codex test` (2026-11-27, codex-cli 0.172.0)

Verified live against mesh peer `codex test` (running `codex-cli 0.172.0` inside maiTerm):
- **C1 / 0.172.0 launcher**: `MAITERM_CODEX_LAUNCHER`, `MAITERM_TAB_ID`, `MAITERM_PORT`, and
  `MAITERM_AUTH` propagated; `MCP initialize` logged `detected_runtime=Codex` with the tab's
  own `x-maiterm-tab` and seeded `mcp-<tab>` (`idle`); `SessionStart` fired on turn 1 with no
  `/hooks` trust prompt and captured `codexSessionId`; `maiterm/listTasks` and
  `maiterm/sendToBridgedAgent` succeeded without `initSession`.
- **C2 (`SessionStart` priming)**: `codex test` confirmed maiTerm's Overlord, task board, and
  workspace stack priming arrived in context via `hookSpecificOutput.additionalContext`.
- **C7 live finding & fix**: Every MCP call (`listTasks`, `sendToBridgedAgent`) fired Codex's
  `PermissionRequest` hook 2–7 s before automatic guardian review approved it without ever
  showing a human prompt. Because `HookPhase::PermissionRequest` immediately set
  `WaitingPermission` and emitted `permission_prompt`, maiTerm spammed desktop/OS
  `"Needs permission approval"` notifications (4/4 calls) and exposed a phantom permission state
  to `open_prompt` / doorbell / Overlord. Fixed by corroborating Codex `PermissionRequest`
  against the live terminal screen (`screen_text` in `codex_approval_overlay_open`) via
  `watch_codex_permission` (250 ms poll while `pending_approvals` is non-empty, gated by
  `PendingApproval::announced`, clearing back to `Active` on 2 consecutive clear reads after an
  approval or denial, and checking `codex_approval_overlay_open` inside `open_prompt`).
- **Remaining manual checks**: (1) restart maiTerm twice and confirm Codex hooks still fire
  without a `/hooks` trust prompt (C1); (2) trigger and answer a live Codex manual approval from
  maiLink on the phone + verify Esc interrupt clears state (C5/C7); (3) bridge/fork two Codex
  tabs via the picker and reload/resume (C6); (4) SSH bridge against `ews@nova` with config
  backup/restore (C1/C3/C4).

## Live verification & follow-up fixes (2026-11-29, v3.20.0 / codex-cli 0.172.0 & 0.161.0)

Live checks against the running `v3.20.0` app (`codex test` peer, `codex-cli 0.172.0`) and
`ews@nova` (`Python 3.8.10`, `codex-cli 0.161.0`):
- **C1 post-restart hook trust & launcher**: After maiTerm restarted onto a new port (`26370` →
  `55709`), `codex test` auto-resumed through `codex-launch.sh`, bound its own `x-maiterm-tab`,
  and fired hooks with **no `/hooks` trust prompt**.
- **C2 resumed `SessionStart` priming**: `codex test` confirmed verbatim that Overlord, task
  board, and workspace stack priming arrived in context on its resumed turn.
- **C7 guardian auto-approved MCP calls (`38eaff4c`)**: `codex test` ran `maiterm/listTasks` and
  `maiterm/sendToBridgedAgent` (twice) with **zero phantom `"Needs permission approval"`
  notifications**. All nine `CODEX_APPROVAL_HEADERS` fragments were verified verbatim in the
  installed `codex-cli 0.172.0` binary alongside `Interrupt` and `SessionEnd` hook support.
- **C1/C3/C4 SSH against `ews@nova` (isolated temp `HOME`, real `~/.codex` untouched)**:
  `launch.sh` probed `codex --help` on `0.161.0` and detected `--no-daemon`; `CODEX_TOML_MERGE_PY`
  replaced commented `[mcp_servers.maiterm] # trailing comment` leaving one table while preserving
  comments and sibling servers on `Python 3.8.10`; `CODEX_HOOKS_MERGE_PY`, `CODEX_HOOKS_STRIP_PY`,
  and malformed-JSON refusal all passed.

**Five bugs found in audit and fixed:**
1. **C6 Codex fork handshake (`server.rs`, `app_state.rs`, `agentBridge.svelte.ts`)**: Codex's
   `SessionStart` hook carries `?tab_id=` and inserts directly into `agent_sessions` rather than
   `pending_agent_sessions`, so when a forked Codex called `initSession({ tabId })` without
   `sessionId`, `server.rs` saw `init_session_id == ""` and never emitted `agent-init-session`
   (`source: "tool"`), causing `agentBridge`'s `pendingOpeners` handshake to time out. Fixed by
   resolving the tab's existing live same-runtime real (non-`mcp-`) session in `initSession`
   before consulting the runtime-scoped `pending_agent_sessions` pool (linking `connection_id`
   and falling back to `Stopped` rows only after), always emitting `agent-init-session`
   (`source: "tool"`) so hooks-off forks still complete the handshake without clobbering
   `partnerSessionId`, and rejecting synthetic `mcp-` placeholder session IDs in `forkTarget`
   before spawning `codex fork`.
2. **C6 fork launch options, one-shot launch & durable runtime tag (`resume.ts`, `adapter.ts`,
   `workspaces.svelte.ts`, `agentState.svelte.ts`)**: Threaded `bypassHookTrust` into
   `buildForkCommand` (`codex fork --dangerously-bypass-hook-trust <sid>`), launched forks via
   `splitCtx.launchCommand` instead of persisting `codex fork <orig>` into `auto_resume_command`
   (so hooks-off or `codex_auto_resume = false` forks never re-fork on reload/restart), persisted
   `commands.setTabRuntime` before refreshing `workspaces`, and updated `setTabRuntimeLocal` on
   `agent-init-session` even when `session_id` is empty.
3. **C5 `Interrupt` queued delivery (`agentBridge.svelte.ts`, `agentMesh.svelte.ts`)**: Listened
   to `agent-hook-interrupt` alongside `agent-hook-stop` so pressing Esc ends inject cooldowns and
   drains queued bridge/mesh messages immediately.
4. **C7 `getTabPrompt` tool description (`mailink/mod.rs`)**: `prompt_tool` now reads
   `oldest_approval(app, tab_id)` first (preferring `description`, then `detail`), matching
   `build_chat_detail`.
5. **C7 multi-row comms prompt guard (`comms/mod.rs`)**: `injection_blocked_by_prompt` now checks
   every session row for `tab_id` instead of stopping at the first `.find(...)`.

- **Remaining live checks (require a build containing the C5/C6 fixes above or a phone)**:
  (1) fork a live Codex tab via the Agent Bridge picker and verify handshake + post-fork resume
  (C6); (2) trigger and answer a live Codex manual approval from maiLink on the phone and verify
  Esc interrupt clears state + drains queued delivery (C5/C7).

## Live `tauri:dev` C5 & C6 verification and fixes (2026-11-30, codex-cli 0.172.0)

Exercised C5 (`Interrupt`, queued delivery, `SessionEnd`) and C6 (`forkTarget`, `establishBridge`
fork handshake, post-fork `reloadTab` resume) live inside `tauri:dev` against `codex-cli 0.172.0`.
The first live run caught **four additional bugs** that unit tests could not expose:

1. **C6 `codex fork` skips `SessionStart` (`server.rs`)**: `codex fork <sid>` never fires
   `SessionStart` on turn 1 — its first hook is `UserPromptSubmit` carrying the new forked UUID
   and `?tab_id=`. Extended the unseen-session auto-registration path (`Gemini | Codex`,
   excluding `SessionStart` and `SessionEnd`) so `UserPromptSubmit` drops `mcp-<tab>`, inserts
   the real forked session, records `contested_agent_sessions` on cross-tab rebinds (preventing a
   stale tab's `SessionEnd` from clearing a reloaded/duplicated tab), and emits `agent-init-session`
   (`%codexSessionId`, `auto_resume_command`, and `partnerSessionId`).
2. **C6 Codex refuses injected `initSession` demands (`adapter.ts`, `agentBridge.svelte.ts`)**:
   Codex's prompt-injection guard rejected `buildForkInitDirective`'s `"Call your maiterm
   initSession tool"` (`"I can't initialize the bridge from this prompt"`), timing out
   `pendingOpeners`. Because Codex 0.172+ already connects HTTP MCP to THIS instance at boot with
   `x-maiterm-tab` (`source: "mcp_init"`, or `agent-mcp-init` if a hook landed first), `primeFork`
   now verifies `mcp_init` on THIS instance, injects a plain readiness notice (no tool demand), and
   completes the handshake while `UserPromptSubmit` wires the forked UUID (~50 ms later). Older
   CLIs without `mcp_init` still fall back to the `initSession` path.
3. **C6 `forkTarget` inherited unexpanded `"~"` cwd (`agentBridge.svelte.ts`, `agentState.svelte.ts`,
   `server.rs`)**: When a user ran `cd /dir && codex` on one line, `osc.promptCwd` stayed `"~"`
   while Codex's hook reported the real `cs.cwd`; booting `codex fork` in `~` stalled startup for
   46 s (blowing past `FORK_BOOT_TIMEOUT_MS` and `FORK_INIT_TIMEOUT_MS`). `forkTarget` now prefers
   hook-reported absolute `cs.cwd` (`cwdFromHook`) over live OSC cwd, while `seed_session_from_mcp_init`
   uses `restore_remote_cwd` on SSH tabs and `hooks_handler` overwrites provisional `mcp_init` cwd
   once a real hook arrives so provisional local `restore_cwd` never beats live OSC cwd or leaks
   into SSH `remoteCwd`.
4. **C5 Esc `Interrupt` fired a phantom maiLink `idle_done` APNS push (`app_state.rs`,
   `server.rs`, `mailink/mod.rs`)**: Pressing Esc mid-turn transitioned `Active → WaitingInput`
   on a session that had completed an earlier turn, causing maiLink's doorbell to push
   `idle_done` ("Finished") 2 s later. Added `AgentSessionInfo::interrupted` (set on `Interrupt`,
   cleared on `Prompt`/`Stop`, preserved symmetrically with `finished_a_turn` when `SessionStart`
   replaces a live row) and snapshotted `interrupted` inside `session_states` (ordered by
   `agent_session_seen` among idle rows) to suppress `idle_done` pushes, WS attention frames, and
   unread state without any TOCTOU window.

**Re-verified live in rebuilt `tauri:dev` after all four fixes:**
- **C5 `Interrupt` + queued delivery + `SessionEnd`**: Esc mid-turn fired `agent-hook-interrupt`
  in 55 ms, drained a queued bridge message immediately, produced **zero** `idle_done` APNS push
  across 14 s (while Turn 1's normal `Stop` still rang), and Ctrl+C exit fired real `SessionEnd`
  removing session state cleanly.
- **C6 live fork + post-fork `reloadTab`**: `forkTarget` rejected `mcp-<tab>` pre-turn-1 and
  resolved `/private/tmp/codex-e2e-verify` post-turn-1; `establishBridge` booted `codex fork` and
  connected `mcp_init` in 1 s, completed the handshake in 4 s with zero refusal, auto-registered
  distinct forked UUID (`01a22d0c` vs `01a22d0b`), persisted `codex resume --dangerously-bypass-hook-trust
  %codexSessionId` + `partner_session_id`, and `reloadTab` resumed `01a22d0c` (not re-forking
  `01a22d0b`) with the bridge remapped cleanly.
- **Only remaining manual check**: answering a live Codex manual approval prompt from a physical
  phone over maiLink (C7 manual-overlay path — unit-tested and header-verified against `0.172.0`
  binary; guardian auto-approve verified live with zero phantom alerts).
