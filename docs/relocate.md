# Move project

A project folder moves — `~/DATA/IDE/aiTerm` becomes `~/DATA/IDE/maiterm` — and everything that
knew it by its path follows: tabs (live and archived), stack services, editor and diff tabs,
watch-script follow-ups and their approvals, and each agent runtime's per-project state, so a
resumed agent comes back in the same session with the same memory.

Two ways in, one engine:

- **Move project…** (workspace right-click menu): maiTerm moves the folder itself. Preferred —
  it can stop the agents first.
- **Locate moved project** (automatic): the folder was moved outside maiTerm. Asked after session
  restore, and whenever a tab finds its saved folder gone.

Code: `src-tauri/src/relocate/` (engine, detection, agent adapters),
`src-tauri/src/commands/relocate.rs` (the ordering), `src/lib/stores/relocate.svelte.ts` (each
window's half), `src/lib/components/MoveProjectModal.svelte`.

## 1. The ordering (`relocate_project`)

1. **Suspend.** Every window, over the window-request channel (`mailink/rpc.rs`, verb
   `relocate.suspend`), suspends its live tabs whose shell is in the folder, plus tabs that
   fell back to home because it was missing (§4). **A running agent must be stopped before the
   move**: Claude keeps appending to the transcript path it opened, and would recreate the old
   project directory behind us. Service tabs are left running; their saved `cwd` is rebased.
   When repointing, tabs already in the NEW folder are restarted too if they run an agent: one
   started there before the folder was located resumed its session by id from the OLD project
   key and keeps writing there (found in the live test). A plain shell there is left alone.
2. **Only if every window confirmed**, the folder is renamed (`fs::rename`, so one volume only —
   across disks the human moves it and repoints). A window that times out (90 s) or refuses
   calls the whole move off, and `relocate.abort` goes to **every** window — including the one
   that timed out, whose suspend is still queued and whose answer will go nowhere. Each window
   keeps what it suspended per move (a session id), and wakes it on abort, now or when its
   late suspend finishes.
3. **Agents** (§3). Best effort per runtime, reported, never fatal: the folder has moved, and
   maiTerm's own paths must follow it regardless.
4. **maiTerm state** (§2), one write under the lock, saved. A failed save is reported, not
   returned: the rebased state is live in memory, and returning would leave every tab down.
5. **Patch + wake.** Each window (verb `relocate.apply`) takes the rebased path fields into its
   mirror — the frontend writes some of these back, and a stale copy would restore the old path
   — and wakes the tabs it suspended through the background restore queue
   (`stores/restoreQueue.svelte.ts`, marked `preserveOrder` so active-group promotion leaves every tab in
   its original strip slot). Each spawns in the new folder and runs its auto-resume command.
   A window that doesn't confirm this step is named in the result: its saved state is right,
   but it should be reloaded.

Refused outright: a relative path, a filesystem root, home or anything above it, a folder into
itself or onto its parent, a destination that exists.

## 2. maiTerm's paths (`relocate_state`)

A **prefix rebase at path-component boundaries** — `/a/aiTerm` rebases `/a/aiTerm/src`, never
`/a/aiTermX`. Case folds when the VOLUME does (`case_insensitive` probes a case-flipped twin of
an existing ancestor) — a `cd`-typed `$PWD` keeps its typed case, but on a case-sensitive volume
`app` and `App` are two projects. A `~/…` value stays
`~/…` while the result is under home.

| Field | Note |
|---|---|
| `Tab.restore_cwd`, `auto_resume_cwd`, `last_cwd` | live and archived tabs; **not on SSH tabs** — their `~` is the remote home, and `last_cwd` there can be either side |
| `Tab.auto_resume_command`, `auto_resume_remembered_command` | free text: exact-case occurrences on a boundary (`/`, quote, space, `;&|)`) |
| `Tab.editor_file.file_path` | unless `is_remote` |
| `Tab.diff_context.file_path` | |
| `FollowUp.due.cwd` | watch scripts |
| `Service.cwd` | |
| `Workspace.file_tree_pin` | the Files root pin (docs/file-tree.md §4.2), local pins only — a `user@host:/abs` pin is a folder on that host; carried to each window's mirror as `pins` |
| `Preferences.backup_directory` | |
| `AppData.approved_watch_scripts` | digests of folder + script, one-way: an approval held by a follow-up that moved is re-recorded under the new folder. A moved folder is the same folder; the "same script elsewhere is another approval" rule (docs/follow-ups.md §5.1) is about a DIFFERENT folder |

## 3. Agent state (`relocate/agents.rs`)

All verified against the installed CLIs on 2026-10-04 (Claude Code 2.1.289, codex-cli 0.157.1,
gemini-cli 0.43.0).

**Claude.** `~/.claude/projects/<slug>/`, slug = every UTF-16 unit outside `[A-Za-z0-9]` → `-`,
past 200 chars cut + base-36 Java hash; of the *resolved* path. Shared by every managed account
(symlink), so one place. The slug is lossy (`a.b`/`a-b`; `/u/p/web` and the sibling `/u/p-web`
share `-u-p-web`), so **each session is decided on its own** by the folder its transcript
records — its LAST `relocated` record if it has one (a session moved before still names its
original folder on line one), else its first `cwd` — and moved (with its `<sid>/` folder) to its new slug. Subfolder sessions have their own
slugs and are moved too. Memory lives under the git root's slug; a directory's other entries
(`memory/`) follow only when nothing of another project's is left in it — otherwise they stay
and the result says so.
- Merges into an existing destination entry by entry, `memory/` file by file; a clash stays
  behind and is reported, never overwritten.
- Shared files (`.claude.json`, `history.jsonl`, Codex/Gemini configs) are edited through
  symlinks (a dotfiles-managed config stays a link) and the edit is redone if the file changed
  meanwhile — agents in other projects keep running and writing.
- Each moved transcript gets Claude's own `{"type":"relocated","sessionId","relocatedCwd"}`
  appended — the last one wins over every `cwd` before it, so history isn't rewritten. Without
  it `claude --resume` from the new folder doesn't find the session.
- `projects` keys in `~/.claude.json` **and each account's own copy** (trust, MCP servers; an
  entry already at the new key wins field by field), `githubRepoPaths`, and `project` in each
  `history.jsonl` (up-arrow history).

**Codex.** `config.toml` `[projects."<path>"]` trust (edited with `toml_edit`, layout kept);
`state_*.sqlite` `threads.cwd`; `cwd` in each affected rollout's `session_meta`/`turn_context`
lines. Rollouts are filed by date, so nothing moves — but `codex resume <id>` asks which folder
to use when the recorded one is gone, which would stall an auto-resume.

**Gemini.** `projects.json` path → slug (keep the slug) and the slug folders' `.project_root`
markers — they must agree, or Gemini claims a fresh slug and the history looks lost. Older
installs: `tmp|history/<sha256(path)>`, one-way, so only paths maiTerm's state knows are found.
`trustedFolders.json` keys.

**Antigravity (`agy`).** Lives under `~/.gemini/antigravity-cli/`:
- `settings.json` `trustedWorkspaces` array entries (rebased and deduplicated, through symlinks).
- `history.jsonl` `"workspace"` fields on matching lines (other lines copied byte for byte).
- `cache/last_conversations.json` path keys (used by `agy --continue`; an entry already at the new path wins).
- `cache/conversation_metadata.json` `conversations.<id>.summary.WorkspaceURIs` (`file://` URIs, percent-decoded/re-encoded).
- `conversation_summaries.db` `conversation_summaries.workspace_uris` JSON array column and `raw_summary` protobuf (`CascadeTrajectorySummary`: `workspaces` field 9 and `trajectory_metadata` field 17), updated inside an `IMMEDIATE` transaction.
- `conversations/<id>.db` `trajectory_metadata_blob` (`CortexTrajectoryMetadata`: `workspaces` field 1, `workspace_uris` field 7, `subagent_spec.workspace_uri` field 8.6), so `agy --conversation <id>` replaces `workspaces[0]` (the `run_command` working directory) instead of keeping the deleted old path at index 0. Duplicate entries after rebasing are deduplicated preserving index 0; all unknown protobuf fields are copied byte for byte, and malformed blobs fail closed with a warning instead of being overwritten.
- `jetbox_summaries_proto.pb` (`SummariesState` cache), when present.
- Intentionally untouched: the derived FTS5 index (`conversations_fts`).

## 4. A folder that is gone (`relocate/detect.rs`)

`pty::spawn_pty` falls back to home when the cwd isn't a directory. That stays — a tab must
still open — but `TerminalPane` now asks `folder_exists` first, and for a missing folder:

- **holds the auto-resume command** — it would run in home and resume nothing;
- **saves the folder it wanted, not home**, through every command that saves a tab's cwd (`relocateFallback.ts`: suspend, archive, the periodic restore context) — home would overwrite the folder it is
  waiting to go back to (the auto-resume-erasure class of bug);
- records the tab as a *fallback* (`relocate.svelte.ts`) and raises the locate prompt.

Locating the folder suspends fallback tabs, puts back the folder they wanted (suspending saved
home), rebases, and wakes them in the right place.

`find_missing` groups missing folders by the one that actually went away (`aiTerm` for tabs in
`aiTerm/src` and `aiTerm/website`) and suggests siblings that hold every subfolder saved state
needed, aren't already used by another tab, git repos first, newest first. A suggestion is
never applied on its own: a wrong pick runs every agent in the wrong project. A whole volume
unplugged (`/Volumes/x` gone) is not a move and isn't asked about.

Closing the prompt dismisses that folder for this run. Each window asks only about missing
folders referenced by its own workspaces; if several windows share one, locating it in any of
them closes the others' prompts. Ephemeral maiTerm-managed worktrees (`hive/`, `wt.noindex/`,
`stack-wt.noindex/`) and Hive agent tabs are never treated as moved user projects.

## 5. Not covered

- SSH tabs and remote folders.
- A move across volumes (maiTerm won't copy; move it, then locate).
- Agents in tabs maiTerm doesn't run (another terminal) — they keep writing under the old key.
