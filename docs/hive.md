# Hive: a coordinator that spawns agents on a goal

> Status: BUILT (§16 steps 1–9, 2026-10-23 to 2026-10-25), not yet tried live in the app. Research behind it: `docs/claude-projects-research.md`
> (what Anthropic's cloud Projects do). Hive is the local version: the same coordinator,
> workers and shared memory, running in maiTerm on this machine, plus a gallery for results
> that aren't code.

> **Naming (Darryl, 2026-10-29):** on screen the coordinator is the **Queen** (labels, cards,
> notices, the phone's details, the Create wizard, its tab's name on a new Hive). This doc, the
> code, the saved role value (`hive_role: "coordinator"`, never renamed: a state file and an older
> build read it), the wire values (`owner`, `reason`) and everything agents read keep
> "coordinator"; the Queen's brief tells it its human's screen calls it the Queen. Not "Overlord":
> that is the window supervisor (`docs/overlord.md`), which runs beside a Hive and skips its tabs.

## 1. What it is

A **Hive** is a workspace whose terminals you never see. You turn an empty workspace into a
Hive the way you turn one into a mesh. maiTerm then starts a **coordinator** agent and draws a
dedicated view in place of the split tree:

- **Left:** the coordinator's chat, one session rendered the way Loom Focus renders a chat.
  You give it a goal and talk to it here.
- **Middle:** the **board**. Every worker the coordinator spawned is a card: the task it owns,
  who it is, what it is doing right now, and whether it needs you.
- **Right:** **worker columns.** Click a card and that worker's chat opens as a column beside
  the board; click another and it switches to that worker (Shift+click opens a second beside
  it). You can read it, answer its prompt, or steer it directly.

A Hive works on a **primary folder plus any number of others**. They can be git repositories,
where each worker gets **its own worktree on its own branch** (its own copy of the code), or
plain folders such as footage, brand assets or documents. Every agent in the Hive reads and
writes one **shared memory**.

A Hive's goal doesn't have to be code. It can be a storyboard, a set of product shots, a
soundtrack or a research report. Everything an agent produces that a person would look at goes
into the Hive's **gallery**: a browsable library of images, video, audio and documents with how
each was made, in the spirit of Higgsfield's library.

```
┌ sidebar ┬─ Hive · Auth rewrite ──────────── Board · Gallery · Memory ──────────────────────┐
│         │ COORDINATOR            │ BOARD                     │ WORKER · Session store     │
│         │ claude · opus · 41% ▮  │ ── wave 1 ──  ── wave 2 ──│ claude · sonnet · 18% ▮    │
│         │                        │ ┌──────────┐  ┌─────────┐ │                            │
│         │ You: rewrite auth so…  │ │● Session │──│○ Login  │ │ Reading src/auth/store.ts  │
│         │                        │ │  store   │  │  flow   │ │ ▸ 4 tool steps             │
│         │ Spawned 3 workers:     │ │ Editing  │  │ waits on│ │ I've split the store into… │
│         │ ┌ Session store  ● ┐   │ │ store.ts │  │ Session │ │                            │
│         │ ┌ Token refresh  ◐ ┐   │ └──────────┘  └─────────┘ │ ┌ Permission: Bash ───────┐│
│         │ ┌ Test harness   ✓ ┐   │ ┌──────────┐              │ │ npm test  [Yes] [No]    ││
│         │                        │ │◐ Token   │ ⚠ needs you  │ └─────────────────────────┘│
│         │ [ message the Hive… ]  │ │  refresh │              │ [ message this worker… ]   │
└─────────┴────────────────────────┴──────────────────────────┴────────────────────────────┘
```

## 2. Principles (the decisions everything else follows from)

1. **A Hive is a workspace mode, not a new window or app.** It goes on `Workspace` like
   `bridge_all` (`Workspace.hive`, §3.2), and gets its own branch in `+page.svelte` like
   `MeshStageView`.
2. **Every Hive agent is an ordinary terminal tab, hidden.** The coordinator and each worker
   are real PTYs running a real agent CLI, with everything maiTerm already does for an agent
   tab: hooks, tab identity, transcripts, prompts, the phone, accounts. They're kept out of the
   tab strip the way stack services are (`docs/stack.md` §7), but unlike a service they **are
   agents**: hidden from the strip is not the same as "not an agent" (§5). **Nothing in the
   Hive is a new kind of agent.**
3. **Columns render the transcript, never the terminal.** A column is Loom Focus's chat for one
   tab. Resizing or opening a column therefore never resizes a PTY, which matters because a
   width change on a streaming Claude duplicates its scrollback (root CLAUDE.md). The PTYs sit
   at one fixed size for their whole lives.
4. **Closing a column never stops an agent.** You stop an agent through an explicit Stop.
   Cmd+W in a Hive closes the focused column.
5. **The human's act of creating the Hive is the approval envelope.** Inside a cap the human
   set, the coordinator can spawn workers without a card each. It can't exceed the cap, it
   can't create Hives, and workers can't spawn workers. Rust enforces all of this by tab
   identity (§7).
6. **Workers never land their own work; the coordinator does, through maiTerm.** A worker
   reports. The coordinator reviews it and lands it: by default straight into each repo's base
   branch (main), with no card (§8). maiTerm carries out the merge, never the agent's own git,
   so it can refuse a merge that would touch anyone's uncommitted work. While Landing is Ask me,
   a land that changes agent or execution config names the files to the human (§8.1). Choosing, when the Hive is
   created, a branch of its own instead lands each worker into `hive/<slug>`, the queen's too
   unless Landing is Ask me, and Base is the human's (§8.3).
7. **Code lands in git; everything else lands in the gallery.** A file a person would look at
   is an asset, kept immutable, with who made it, for which task, and how. Rust owns the gallery
   store; agents add to it through a tool, never by writing into it (§10).
8. **maiTerm owns the facts; agents read them.** Whether a worker exists, runs, waits, or has
   landed comes from tabs, PTYs, hooks and git, never from a ledger agents are asked to keep
   in step with reality. The coordinator's tools read state; none of them declare it. A worker's
   "done" counts only with receipts (§7.7). ruflo is the cautionary example (§15): its swarm is
   JSON records the model keeps in sync, and most of its bugs are those records drifting.
9. **Reuse before invent.** The cards are maiTerm Tasks. Prompts go through `PromptCard`,
   blockers through `BlockerCard`, delivery through `deliver_to_agent`, memory is Claude's own
   auto memory pointed at a shared directory, and "send this asset to an agent" is the
   composer's existing attachments.

## 3. Turning a workspace into a Hive

Creating a Hive is a guided wizard, opened from the workspace row's menu ("Make this a Hive…").
It's offered only when the workspace has **no tabs** (or only one fresh, unused shell, which the
Hive replaces). One question a step (Darryl, 2026-10-27: the single scrolling sheet read as a
preferences screen): **Goal** (goal, name, project brief and its files, rules for every agent folded away), **Folders**, **Crew** (workers at once,
models, how work lands, push after land, the phone), **Tools** (tools, budget), **Stack**, and
**Review**, a plain-language account of what Create will start. Every step but Goal and Folders
has defaults, so Next is all most of them need. The step rail is a running receipt: a step passed
shows what was chosen there, and any step whose earlier steps are complete opens from it
(`HiveCreateSheet.svelte`; each step's check is its part of `validateSpec`).

Nothing in it sends the human away to start over (Darryl, 2026-10-30, after doing exactly that):

- **Closing keeps the answers.** Escape, the close button or a click on the backdrop keeps a
  draft for that workspace (`lib/hive/createDraft.ts`, in memory), and reopening lands where it
  was, with **Start over** in the header. Create and Start over clear it.
- **An untrusted repo is a row with a button**, "Trust this repo", saying the wizard can carry on.
  Review repeats it for any repo still untrusted. Trust is read again whenever the window regains
  focus, so trusting it some other way needs no restart. Running `claude` in the workspace's own
  shell, which the old wording suggested, is what used that shell up.
- **The menu offers "Make this a Hive…" for any workspace that could be one** (not a Hive, not the
  Overlord's). What stands in the way is the sheet's to say. When it is one used tab with no agent
  running and no open tasks, and Rust reads its shell as idle at its prompt with no child process, so no background or stopped job (`Preflight.closable_tab`, read again at the click), the sheet offers **Close "…" and use this workspace**, on the human's
  click.

**Defaults for new Hives** (Darryl, 2026-10-31: the full tool checklist every time was too much).
Preferences → Hive (`HiveDefaultsSection.svelte`) holds `Preferences.hive_defaults`: the tools to
start ticked, the queen's and workers' model and effort, workers at once, budget, phone, push after
land and default rules for every agent. It also holds who approves the queen's changes in a new
Hive, `access_approval` and `settings_approval` (Darryl, 2026-11-21: "i should be able to set whether
i want to autoapprove that or manual approve"). Create puts them on the Access and Settings
checkpoints (`create::apply_approval_defaults`; "" keeps the built-ins: Access the queen's, Settings
Ask me). The wizard starts every one of those from it when it opens
with no draft and on Start over; a draft still wins, since it is what the human already typed.
Unset fields (empty, null) are the built-ins below (`lib/hive/defaults.ts` `wizardStart`). Default
rules prefill the field and open it. A default tool not detected on this machine any more is
dropped silently. With default tools, the Tools step shows them as one line ("From your defaults:
ffmpeg, Figma, frontend-design (+4 more)") with **Change** behind it; otherwise, and after Change,
the same grouped, filterable picker as Preferences (`HiveToolPicker.svelte`). Above the picker the
step shows **What it can make** (`HiveMediaPanel.svelte`): what this Mac already covers for
video, image, voice and the rest, and what to set up for a capability nothing covers. It is
read-only, opens by itself only for a goal that names media or a Hive with no git folder, and
never changes the picks. Hive settings has the same panel in a read-only Tools section, and
Preferences → Hive a folded one (docs/hive-media.md §7). A **skill pack**
(two or more skills sharing SKILL.md `metadata.package`, or a trailing `(word)` on the
description, as most of gstack's do; untagged members are found by the pack's own skill folder holding
a folder per member, and by a `<pack>-` name prefix on a declared pack: `DetectedTool.pack`,
`create::skill_tools`) is one row there, "gstack
— 54 skills", whose checkbox picks every member and whose arrow lists them; a filter matching a
member opens it. Ids stay per skill (nothing downstream knows packs); a pack picked whole in
Preferences is also stored by name (`hive_defaults.packs`), so a skill the pack adds later is
picked too. **Save as my
defaults** on the Tools step writes the current tool picks and crew choices (not the rules) back.
`hive_defaults` is deliberately not in `preference_meta`: no agent can change what a new Hive may
spend, or which tools it gets, through `setPreference`. Every field is a String or number, never
an enum.

The fields:

| Field | Meaning |
|---|---|
| Name | The workspace name; also the workstream name on the task board |
| Folders | **Primary** (required) plus any number more. The Primary defaults to the folder of the window's active tab (the workspace being converted usually has none, so it's the tab the human was last looking at), and to nothing when that tab has no known folder; the human then picks one. Each folder is detected as a git repo or a plain folder; a repo shows its Base branch (default: its current branch). See §6.1 |
| Goal | One line. Shown on the Hive header, and sent to the coordinator first. Never enough to start workers on by itself (§3.5) |
| Project brief | Optional, up to 32,000 characters, plus up to 10 attached files (5 MB each). **The coordinator's alone** (§3.5): the plan, background, constraints, or where to get them ("Bridge to the API tab for the specs") |
| Rules for every agent | Optional, up to 16,000 characters (Projects' instructions limit), folded away by default. Every worker gets them too, so only rules for all work: tools, style, places not to touch. Stored as `Hive.instructions` |
| Workers at once | **Hard cap**, enforced in Rust (default 24, at most 64; §6.8). A ceiling, not a target: the coordinator starts what the plan needs. What it counts is §3.1 |
| Landing | **Land to Base** (default: the coordinator merges each finished worker into its repos' Base) or **A branch of its own** (§8.3: the queen lands each worker into `hive/<slug>`; Base is the human's). **Fixed at creation.** It's a branch topology, not a checkpoint: the Landing checkpoint (§7.4) only decides who calls `hiveLand` *within* the mode, the queen by default in either (2026-11-18). Switching later would fast-forward integration commits into Base, so a different mode means a new Hive |
| Stack | The services this Hive's work needs, proposed from the repos' own stacks and the human's other workspaces (§6.8). See step 3 below |
| Land check | Optional command per repo that must pass before a land (e.g. `npm run check`), run on the reviewed commit merged with Base in a temporary worktree (§8.1) |
| Setup command | Per repo, run in every new worktree before its agent starts (e.g. `npm ci`) |
| Models | Coordinator and worker runtime/model/effort (default: Claude, coordinator lower effort, as Projects does) |
| Tools | What the Hive can make things with: generation MCP servers, skills, local CLIs, ComfyUI (§10.3). Detected; it tells the coordinator what is really available, and offers the `/generate` skill as an optional install |
| Budget | Dollars the Hive may spend on paid generation (default $10). A rule agents follow and a total the human watches (§10.3) |
| Push after land | Off by default. On: each land to Base also pushes that repo's Base (§8.5) |

On **Create**, maiTerm:

1. Lays out the Hive's folder on disk (§6.2) and the coordinator's worktrees: one per git
   folder, detached at its Base tip in the default mode, or on a new **integration branch**
   `hive/<slug>` in the approval mode. The coordinator reads code there, never in the human's
   checkouts.
2. Creates the shared memory directory, writes its `MEMORY.md` with the fences (§9) and seeds
   it with the goal, and creates an empty gallery (§10).
3. Sets up the Hive's stack (§6.8). Stacks are per workspace (`Workspace.stack`), so copying
   the repo's stack as is would start a second Postgres or dev server beside the human's. So:
   - **Infrastructure the human already runs** in another workspace is not copied. The Hive's
     service is a reference, `Service.shared_from {workspace_id, service_id}`: the Hive never
     starts, stops or retargets it, and its port fills the Hive's env templates.
   - **Code-bearing services** must take their port from `{port}`. One with a hard-coded port
     that another workspace's service is using is refused, and the sheet says which. One with
     a free hard-coded port is imported as a one-copy service, taken in turns, and flagged.
   - **The main read copy** reuses the human's running service for that repo on Base when
     there is one, rather than starting its own.
4. Creates the coordinator tab hidden, launched in its home folder (§6.3) with the Hive's
   settings, and sends it the Hive brief: role, goal, project brief, folders, tools, rules. The
   project brief's attached files are copied into its home's `brief/` first.
5. Switches the workspace's view to the Hive.

Folders can be added later in Hive settings. New workers can use them, and the coordinator is
told by message.

### 3.1 What the cap counts

"Workers at once" counts **agent processes that are live or launching**: a worker in Starting
once its agent has been launched, Working, Needs you, Idle, Reported or Landing (§4.3), and
every reviewer (§7.7). It doesn't count the coordinator, a worker that's Landed, Failed or
Stopped, or a worker **waiting on `depends_on`**. A waiting worker is only a task and a card: its
worktrees, setup and agent are created at launch, so it branches from Base as it is then, after
the work it waited on has landed (§6.4). Rust re-checks the cap, the fuses (§7.8) and the
quota breaker at launch; if any of them blocks, the worker keeps waiting and its card says why.
A dependency that fails or is undone shows "blocked: <dep> failed" (or "undone") on the waiter's
card, and the coordinator is told by a framed message.

### 3.2 The record

A Hive is `Workspace.hive: Option<Hive>` in the state file:

```rust
struct Hive {
    id: String,              // its own uuid, never the workspace id
    goal: String,
    instructions: String,    // rules for every agent
    brief: String,           // the project brief, the coordinator's alone (§3.5)
    brief_files: Vec<String>, // its attached files' copies, in <coordinator home>/brief/
    criteria_confirm: String, // "" (from before it) | "needed" | "asked" | "confirmed" (§11.4)
    criteria_key: String,     // the open criteria question's blocker key
    folders: Vec<HiveFolder>, // { name, path, kind, base, setup, land_check, primary }
    cap: u32,
    landing_mode: String,    // "base" | "integration"; fixed at creation
    models: HiveModels,      // coordinator and worker runtime/model/effort
    tools: Vec<String>,
    checkpoints: BTreeMap<String, String>, // checkpoint -> "coordinator" | "ask"
    budget_cents: u64,
    push_after_land: bool,
    settings: HiveSettings,  // the other Hive settings sections name: prompt timeout (§4.7),
                             // localhost widening (§6.7), queued commands and resources (§6.8),
                             // extra config paths (§8.1), routing (§7.9), output folders (§10.3)
    criteria: Vec<String>,   // completion criteria, current list (§11.4)
    status: String,          // "active" | "paused" | "done"
    done_at: Option<i64>,    // set by hiveFinish (§11.4)
    chapters: Vec<HiveChapter>, // earlier goals, archived by New goal (§11.5); len = current chapter
}
```

Every kind field (`kind`, `landing_mode`, the checkpoint values, `status`) is a **String**, for
the same reason as `Tab.hive_role` (§5): a new serde enum variant makes an older build load an
empty state. The id is the Hive's own because `<app data>/hive/<id>/` is named by it, and
duplicating a window or importing re-mints workspace ids (`window.rs:749-756`).

Where each piece of state lives:

| Where | What |
|---|---|
| State file | `Workspace.hive`, `Tab.hive_role`, the Hive's tasks (its workstream), its stack definitions, pending `⟦HIVE RUN⟧` results (§6.8), and the machine-wide spawn counters and breaker expiry (§7.8) |
| `<app data>/hive/<id>/` | Memory, gallery, worktrees, scratch, each task's launch record and session list (§11.1), precedents (§7.5), and the logs Rust keeps for the Hive (§6.2) |
| Rust memory only | The run queue (§6.8), spawn reservations (§7.8). Rebuilt from the above after a restart, never persisted as truth (principle 8) |

### 3.3 Turning a Hive back into a workspace

A Hive can be turned back into a normal workspace only once it has no live workers. Rust then
**clears `hive_role` on every tab** in the workspace and runs `heal_pane_active_tab`, so the tabs
appear in the strip as ordinary tabs and one becomes active. Without that, they'd stay hidden
and the workspace would look empty. `Workspace.hive` is cleared; worktrees, memory and gallery
stay on disk, and nothing is deleted. The other lifecycle paths (duplicate, move, archive,
close, share) are in §11.2.

### 3.4 Changing settings after Create (Darryl's direction, 2026-10-26)

Using a Hive for real showed the settings that matter most can't wait for a new Hive: how many
workers run, which model they use, and what their sandbox may reach. So these change after
Create (`hive/change.rs`, Hive settings → **Workers and access**, also opened from the header's
Slots readout):

| Setting | Who may change it | Takes effect |
|---|---|---|
| Workers at once (`cap`, 1–64) | Both (the coordinator under the Settings checkpoint) | At once. Lowering it stops nobody: no new worker starts while more are running |
| Coordinator and worker model and effort | Both | Each agent's next launch (the launch builder rewrites its settings, §11.1). A worker spawned with its own model keeps it |
| Hosts every builder may reach (`settings.worker_hosts`) | Both | Each worker's next launch. Added to `allowedDomains` after the registries (`settings::worker_domains`); never a repo remote's host; never given to reviewers |
| Push after land | Both: the coordinator under the Settings checkpoint, except that switching it on is always a card | The next land |
| Workers on the phone (`settings.workers_on_phone`) | Both (the coordinator under the Settings checkpoint) | Workers started from now on |
| Tools (`Hive.tools`), and the generator hosts and output folders the added tools need | Both: the human in Hive settings → Tools (`hive/tool_change.rs`), the coordinator with `hiveChangeSettings` `add_tools`/`remove_tools` under the Access checkpoint (`change_plan.rs`). The coordinator may *ask* for a missing media capability (`hiveRequestCapability`, a `tool_setup` card, docs/hive-media.md §8): the human's approval sets it up, and once it is Ready its tools join through the same write, with only the hosts the card named (and the output folder of a local server it said joins) | Each worker's next launch, and the coordinator's brief at its next launch. The launch builder reads the record fresh every time, so nothing caches it. A running worker keeps the tools it started with |

**Tools change in Hive settings → Tools** (docs/hive-media.md §7), a window command
(`hive_set_tools`, with `hive_tools_change_preview` before Save). Every id is checked against a fresh
detection. A newly added one must be on this Mac now, and one the Hive already has may stay though
detection no longer finds it. A setup-only program (`cli:brew`) is refused. The hosts offered are
`create::generator_hosts` for the newly added tools only, which are the catalogue's `sandbox_hosts` and a
recognised server's own host, never `unverified_hosts` or `result_hosts`. Only the ones the human
leaves ticked join `settings.gallery.generator_hosts`, checked like Budget and generation's own edit
and looked up like any added host. A removed tool's hosts stay until the human removes them there.
A local MCP server maiTerm runs itself (docs/hive-media.md §12.1: MiniMax, Meshy) writes its files
into its own folder, `<OS cache folder>/<app data slug>/mcp-out/<server id>`, outside maiTerm's data
folder. Adding it offers that folder too (`folders_offered`, from `create::tool_output_folders`),
ticked: the ones left ticked join `settings.gallery.output_folders`, checked as Budget and
generation checks a folder (`tool_change::check_folders`), so `galleryAdd` takes its files (§10.3).
A removed tool's folder stays there too. At Create, a picked local server's folder joins at once,
as its hosts do. The change is a line in `logs/settings.jsonl`, and the coordinator gets one framed notice of what was
added and removed. No change hands a worker a skill or a plugin: skills load from user settings a
worker never reads, and no plugin is a detected tool.

**The queen changes any setting with `hiveChangeSettings`** (Darryl, 2026-11-21: "queen should be
able to set anything", after Hives stalled for hours on a worker that couldn't reach a website or a
local Postgres). It covers everything Hive settings does: workers at once, models and efforts,
the workers' advisor, folders' setup and land check, push after land, workers on the phone, the run queue, the budget,
generator hosts and output folders, tools, hosts, database sockets, the prompt timeout, the digest,
the worker check (§7.4) and the checkpoints. Two checkpoints decide what applies at once and what
goes on a card (`hive/change_plan.rs`):

- **Access** (default: the queen): what workers may use, which is hosts, database sockets, tools and
  generator hosts. A grant applies at once, answers each sandbox blocker it settles, and is logged.
- **Settings** (default: Ask me): everything else.
- **Always a card**, whoever holds either: a change of a checkpoint (the human's approval switch
  itself), a budget raise (money) and switching push after land on (a push leaves this
  computer; the human's answer, 2026-11-21). Lowering the budget, or switching pushing off,
  follows Settings.

A call may mix them. The parts the checkpoints hand her apply, and the rest goes on one
`hive_settings` card only the human approves (`docs/agent-requests.md`), naming each change in
maiTerm's words, with her reason quoted. Each half is first reduced to what actually differs from
the record, so a card stores only what it shows and nothing applies unseen on a later approval.
The run queue is replaced whole, so its card names every command added, removed or changed, with its
extra write folders, environment, resources and services. Of the environment it shows the names, and
a value only when it is a switch, a small number or a placeholder: any other is a short fingerprint,
since cards reach the phone and the logs, and no rule about names finds every secret.
Every check that needs the disk, a tool detection or a DNS lookup runs first. Then one pure function
(`apply_all`) works the whole change out on a copy of the record and checks every limit on the
combined result, and that copy is saved under one write lock. A change therefore applies whole or
not at all. Only the budget is a second step, through Budget and generation's own write, since a
raise there also closes the budget row.

On approval Rust applies the stored change, checked again against the record as it is then (a
change whose lines would now read differently is refused, and she asks again), and
tells the coordinator; a denial is told too. An approved checkpoint change hands any
prompt she holds under a checkpoint that is now Ask me to the human, as Hive settings → Autonomy
does. Each card stands alone (at most five waiting, like any tab's). A pending card
survives a maiTerm restart. What applies at once
gets a notice to the human (`hive-settings-changed`) and a decision-log line as hers. Neither
checkpoint is earnable (§7.6): only the human hands it over. Every change, by anyone, is a line in
`logs/settings.jsonl`, and the human's own changes are told to the coordinator. The limits Rust
holds for anyone hold for her: never a repo remote's host, home or a private address (and a name
she grants must resolve now), a socket not named like a database's, or a tool not detected on this
Mac.

**No host may answer this computer or its network.** Besides `normalize_host`'s refusals (IP
literals, `localhost`, `.local`), well-known public names for 127.0.0.1 (`lvh.me`, `*.nip.io`,
`localtest.me`…, `budget::LOOPBACK_DOMAINS`) are refused, and a host added by any path is looked
up and refused when it answers a loopback, private or link-local address (`change::refuse_private_hosts`;
a `*.` entry by a name under it). A name that doesn't resolve yet still passes, and whoever owns
it could point it home later, so each worker's hosts are **looked up again at every launch** and
one that now answers home is left out of its sandbox (`change::points_home_blocking`, 2 s each).
maiTerm's own servers (the MCP server, maiLink) also answer only a request whose Host is
`localhost`, a `.local` name, a loopback, private, link-local or VPN address, or this computer's
own address (`host_guard.rs`, Darryl's call: localhost, loopback and LAN). That stops a browser
page, which can't choose its Host; **it doesn't stop a worker's shell**, which can send
`Host: 127.0.0.1` through a host that was public when looked up and pointed home since, while
that worker runs (found by review, 2026-10-26). Closing that needs the sandbox proxy to refuse a
connection that resolves home, which is Claude Code's, not ours; until then the default keeps
hosts the human's decision, and the routes' own auth still applies.

**On the phone, by default only the coordinator is a chat** (Darryl, 2026-10-26): it speaks for
its workers. The Create sheet offers the coordinator only (default), the coordinator and its
workers, or nobody (`keep_off_phone`, fixed at Create since the coordinator launches at once).
A worker's tab is made `mailink_excluded` unless its Hive shows workers; tabs made before a
change keep theirs. The trade: a worker's prompt that falls to the human (a timeout, a take-over)
can't be answered from the phone while workers are off it; the human tells the coordinator
from its chat, or answers in the Hive view.

### 3.5 The project brief, and how a Hive starts (Darryl's direction, 2026-10-30)

A one-line goal is rarely enough to start a project well, and a field that reached every agent
was the wrong place for a plan: Darryl avoided Instructions for that reason. So the Create
sheet's Goal step has two fields:

- **Project brief: the coordinator's alone.** It goes into `brief.md` whole, with the attached
  files listed by their copies' paths. No worker's brief carries it. That is about focus, not
  secrecy: a worker's sandbox limits writes and network, not reads, so one that went looking on
  disk could find it. **Workers know what the
  coordinator tells them**: their spawn brief, their role, the rules and shared memory. The
  coordinator's brief says so, and asks that each spawn's brief carry the context its task needs.
- **Rules for every agent**: what was Instructions, renamed and folded away. Kept for rules that
  apply to all work, which the coordinator would otherwise have to repeat in every task.

The files are copied at Create, so the coordinator reads them in its own home without a
permission prompt, as they were when the Hive was made.

**How it starts.** While the criteria are unconfirmed, `brief.md` has a **Starting work** section,
and the kickoff says not to start workers on the goal alone:

1. Get what the project brief points to: read every attached file. If it names a tab to bridge
   to, find its id with `listWorkspaces` and ask with `bridgeWith` (§5.1). The human approves
   that card: a sentence in the brief states the human's intent, but only their click approves.
2. Judge whether that is enough to write criteria it could check. If not, raise **one decision
   blocker per gap**, each on its own task row with options and a recommendation, and wait.
   Don't guess. (It was one blocker listing every gap until Darryl, live, 2026-10-31: "make
   multiple decision prompts, not all of them in one".)
3. Set the criteria with `hiveSetCriteria`. The human confirms them (§11.4).
4. Plan, and start workers once confirmed.

### 3.6 A new project (Darryl's direction, 2026-10-31)

A Hive started on an empty folder is building something from nothing, so the sheet asks nothing it
can't know yet. A folder holding nothing but `.git` (and `.DS_Store`) is `empty`; a repo with no
commit is `unborn` (`layout::detect_folder`). The sheet offers an empty one as a git folder with
Base `main` (an unborn repo: the branch its HEAD names) and no setup or land check fields, only a
line saying what Create will do. An empty folder inside another repo becomes a repo of its own.

**Nothing on the folders step sends the human away to fix something** (Darryl, 2026-10-31): an
innocuous fix is made automatically, and one that isn't gets a button on the row. An unborn repo
**with files** gets **Commit these files** (`hive_commit_first`): the human's click makes
everything `.gitignore` leaves its first commit. Until then Create is refused, on the sheet
(`validateFolders`) and in `resolve_folders`. A read copy is a checkout of a commit, so an empty
first commit would hand workers an empty repo while the code sits uncommitted (review of
679b1ba2). Committing the human's files isn't innocuous, so it's a button, never automatic.

At Create, before the read copies are made (`create::start_new_repos` → `layout::start_repo`):

- an empty folder that isn't a repo gets `git init`, with HEAD pointed at Base (not `init -b`,
  which git before 2.28 lacks);
- it, or an empty repo with no branch at all, gets an empty first commit on Base, made from an
  index of its own, so a read copy has something to check out. In an empty orphan checkout whose
  Base exists, Base is checked out instead (the empty working tree loses nothing): an empty commit
  pointed there would land on top of its history. The committer is the repo's identity, or
  `maiTerm Hive` when it has none;
- a folder still empty (given that first commit) is trusted in the root the Hive's agents launch under. Trusting a repo is otherwise the
  human's act (§6.6), because it lets the repo's own settings, hooks and MCP servers run; an empty
  folder has none, and the human chose it for this Hive. A failure to trust leaves the usual
  untrusted warning.

A Create that fails later leaves the repo made: an empty first commit, nothing more.

The queen sets each git folder's commands as the code grows, with `hiveChangeSettings` `folders`
(`{name, setup?, land_check?}`, `""` clears one). Her brief lists each folder's setup and land check
("none yet") and says to set them. A **land check** runs inside the workers' sandbox, so its change
follows the Settings checkpoint like a model. A **setup** runs outside any sandbox before each
worker starts (`launch.rs`), so a change to it is always a card the human approves, whoever holds
the checkpoint: otherwise the queen could run anything unsandboxed without the permission prompt her
own Bash would raise. Both are one command line, at most 1,000 characters. The human has no editor
for them after Create yet; they approve the queen's cards.

The brief alone didn't get them set (the live "EWS Partners" Hive, 2026-10-31: no setup, no land
check and no queued commands after workers had built and reported, although criterion 1 named the
land check, and a worker's `hiveRun npm test` was refused). So every `⟦HIVE REPORT⟧` from a worker
whose git folder has neither a setup nor a land check ends with one maiTerm line telling the queen
to set them with `hiveChangeSettings folders` from the commands the report used
(`report::unset_commands_line`), until either is set. A worker's `hiveRun` of an unlisted command
is refused with the next step: ask the coordinator to make it the folder's land check (which makes
it runnable, §6.8) or to have the human queue it, and meanwhile run it in its own shell.

### 3.7 An agent proposes a Hive (Darryl's direction, 2026-11-01)

The human often plans a project with an ordinary agent tab first, then wants that agent to hand
the plan to a Hive. **`proposeHive`** lets it, without giving any agent the Create (§7.3): the
agent offers, the human creates.

- **Who.** Any local agent tab outside a Hive. It isn't listed to a Hive agent and Rust refuses one
  (`refuse_agent_tool`: principle 5), and it isn't listed on Windows (`platform_refusal`). A
  bridged ssh tab is refused in its window: its paths are on its host. It is on
  `OWN_TAB_ONLY_TOOLS` and `PEER_ADDRESSING_TOOLS` (the request names the caller) and runs in the
  caller's own window (`target_owner_window`).
- **What it passes.** `goal` (required), `name`, `brief`, `brief_files`, `folders` (absolute; the
  first is the Primary; default the agent's own folder), `cap`, `worker_model`, `worker_effort`.
  `lib/hive/proposal.ts` checks the shapes and limits, and Rust checks each brief file as Create
  will copy it (`hive_check_brief_files`), so the agent hears about a wrong path, not the human.
  **`media`** (optional, built 2026-11-05, docs/hive-media.md §8) is a list of media capability
  ids. The catalogue judges it (`hive_media_check_requested`, `media::check_requested`): unknown
  ids are dropped and named in the answer (`media_note`), repeats count once, and the list is
  capped at the number of capabilities. The Create sheet then opens its Tools step's "What it can
  make" panel, tags those rows "Asked for" and lists one that lives under More in the main list
  (no card opens, and More never opens by itself: open cards pushed the Tools picker off the
  screen). The seed is spent by the panel's first mount, so Back then Next shows no tags and
  re-opens nothing; a kept draft keeps the ids for the next time the sheet opens. A new-goal
  target ignores it: that sheet has no media panel.
  **What the Hive has access to** (Darryl, 2026-11-21) can be proposed too:
  - **`tools`** is a list of detected ids (`mcp:`, `cli:`, `skill:`). They are added to the human's
    default picks, never replacing them. An id not detected on this Mac, or a setup-only one, is
    dropped and named back (`tools_dropped`). A skill reaches only the queen: workers have none.
  - **`coordinator_model`** and **`coordinator_effort`** set the queen's model and effort.
  - **`worker_hosts`** and **`worker_sockets`** are grants for every worker. They are checked when
    the proposal is filed, exactly as Create checks them against the proposed folders' remotes
    (`hive_check_worker_grants`): no repo remote's host, nothing that answers home, only a
    database's socket, and within the limits. So the agent hears a refusal, never the human after
    approving. The sheet shows them on Review as removable chips, and the card names every one.
  - Create stores them in `settings.worker_hosts` / `worker_sockets`, checked again.
  - A new-goal target doesn't apply any of them, and says so: they are Hive settings, which the
    queen changes with `hiveChangeSettings` (§3.4).
- **What happens.** An agent request, kind `hive_propose` (docs/agent-requests.md), one per agent:
  a second call ends the first (`replace_proposals`). It shows in
  the Loom's Decisions and on the phone. On the desktop its button is **Open in the sheet**, which
  makes a new workspace named for the Hive — nested under the proposing tab's top-level workspace
  in the sidebar (`parent_id`, respecting one-level nesting; Overlord stays top-level) with any
  redundant leading parent-workspace prefix stripped from the proposed name (e.g. `XYZ BUILD`
  under `XYZ` becomes `BUILD`) — and opens the Create sheet
  there, seeded with the proposal (`createDrafts.seed`, taken once). The proposal's folders are
  detected like any the human adds, and everything it doesn't name starts from the human's Hive
  defaults. The header says whose proposal it is. A proposed folder that can't be added is named on
  the folders step, never dropped in silence (the next would quietly become the Primary). Closing
  the sheet keeps it as that workspace's draft, like any (closed while its folders are still being
  detected, the proposal itself is put back instead); Deny discards it. A proposal
  opened over an open sheet replaces that sheet, which keeps its own draft. A workspace made for a
  proposal that is never created stays an ordinary one.
- **A Done or paused Hive already on that folder takes it as a New goal** (`proposalTarget`): when
  a Hive in the window has the proposal's primary folder among its own, the request offers it
  that Hive's next goal (§11.5) rather than a second Hive on the same repo. An active Hive is left
  alone, so that proposal stays a new Hive. Review opens that Hive and its New goal sheet with the
  proposal's goal, brief and files in place of the old goal's (`newGoalProposals`, taken once;
  HiveView opens the sheet on mount or on `hive-open-new-goal`). The sheet says whose proposal it
  is, names any proposed folder the Hive doesn't have and that suggested worker settings aren't
  applied (both are Hive settings), and offers **Make a new Hive instead**. A Hive deleted or
  restarted before Review gets a new Hive. `reviewProposal` is the one entry for either target.
- **On the phone, Approve is the Create** (or the New goal sheet's Start), so maiLink never sends
  the human to the desktop. maiLink can't show a sheet, so the card is the sheet's answers, filled
  in when the request is filed (`lib/hive/proposalCard.ts`):
  - the folders as detected, each with its kind and Base;
  - the human's Hive defaults (`wizardStart`), with the proposal's cap, queen and worker settings over them;
  - the tools those defaults name (`defaultToolIds`), plus the proposal's, each named;
  - the proposal's worker hosts and sockets, each named;
  - landing on Base, and an empty stack.

  Every line is maiTerm's words. A git folder's setup is named, because it runs outside the
  sandbox. **What an approval does to the human's folders is on the card too.** It trusts an
  untrusted repo ("Approving also trusts ‹repo› for Claude under ‹account›…"). It commits an
  unborn repo's files as its first commit. Either way the human's tap on a card that says so is
  their click (§6.6). The goal and the start of the brief are the `reason`, quoted as the agent's.
  A proposal the phone couldn't create as it stands (`validateSpec`) is refused to the agent at
  filing.
- **At a phone approval, the window builds the plan again first** (`carryOutHiveProposal`):
  - **If anything moved** (a folder's trust, the defaults, the tools, the target Hive's state),
    nothing is done. The card fails with that said, and a fresh card replaces it.
  - **A new Hive:** maiTerm commits and trusts what the card said, makes the workspace, and
    runs `createHive`, which switches the desktop to it, as the card says. If that fails, the
    workspace is removed again.
  - **A New goal:** the Hive's rules and settings are kept, and so is its memory folder
    (`hiveNewGoal`). It is refused while `hiveNewGoalPreview` holds it, for unlanded commits or
    another reason; the card lists those reasons when it is filed.

  The asking agent is told the outcome either way.

## 4. The view

### 4.1 Layout: Miller columns

The Hive header carries the name, the goal, worker counts, Pause, settings, and four views:
**Board · Needs you · Gallery · Memory** (Needs you is §4.8). The coordinator column stays put
whichever view is showing, so you can talk to the Hive about what you're looking at.

Columns run left to right, each one resizable by its border (the widths are kept per viewer
in `localStorage`, as the Loom does):

| Column | Width | Notes |
|---|---|---|
| Coordinator | 380–560 px | Always present; can be collapsed to a 44 px strip with an unread dot |
| Board | flexible, min 260 px | Shrinks to a **rail** (200–240 px, compact rows) when a worker column opens |
| Worker columns | min 420 px each | **At most two** side by side. A click on a card **switches**: its column shows in place of the open unpinned ones. **Shift+click adds** it beside them; a third replaces the least recently focused unpinned one. A pin keeps a column open through both |

**The widths have to fit a laptop.** Coordinator 380 + rail 200 + two workers at 420 is about
1420 px before the 215 px sidebar and an open Files column (280 px, which counts in the
budget). When the main area is narrower than what's open, maiTerm gives way in this order:

1. Drop to **one worker column** (the least recently focused unpinned one closes; a pinned one
   stays and the other closes).
2. **Collapse the coordinator** to its 44 px strip.
3. Nothing further: the main area **never scrolls horizontally**, and no step refits a PTY
   (principle 3, §4.5).

The board turns into a rail rather than disappearing, because the human keeps needing to jump
between workers. The rail is the same cards in compact form (badge number §4.6, state dot,
title, activity line), sorted by the order in §4.3. A rail title **wraps to two lines** rather
than clipping, since worker titles often share a prefix ("Session store: reads", "Session
store: writes"), and the full title is on a `Tooltip.svelte` (never a native `title=`).

**Opening and closing columns** (`hive/columns.ts`, `openColumnAs`). A human clicking another
worker expects to switch to it, not to grow a column, so a plain click (and Cmd+2…9, a
notification, the gallery's links) shows that worker **in place of** the unpinned columns, in the
first unpinned one's place; pinned columns stay put. Shift+click opens it **beside** them, and
while fewer than two are open a dim line at the foot of the rail says so. Each column's header
has its ⋯ menu and, at the top right, **Close column**. A click on the rail's **empty space**
(not a card or a control, not the end of a drag or a text selection) closes every unpinned
column, and with none pinned the board comes back to full width.

**Files in a Hive.** The Files column follows "the active tab" (`docs/file-tree.md`), which a
Hive never has, and today's fallback (`fileTree.svelte.ts:649-705`) would adopt the first hidden
Hive tab. In a Hive it follows the **focused column's tab** instead: a worker column shows that
worker's primary worktree, the coordinator column its read copy (§6.3). `followableTab` and
`fallbackTab` use `isStripHidden` (§5), so they never pick a Hive tab on their own.

This is not an overlay. The Loom left the terminal area because a heavy drawer fought a live
terminal for paint and keyboard (`docs/loom.md`). A Hive has no visible terminal, so its
columns are the whole main area, and nothing fights.

#### 4.1.1 Where a Hive stands: the progress estimate and the crew gauge

Built 2026-11-26. The human needs to tell at a glance how far a Hive has come, and a Hive can
spread to 180 workers, so the header carries two gauges (`lib/hive/progress.ts`):

- **The queen's progress estimate**, under the goal: a bar, her percentage, her one-line note
  ("Auth and checkout landed; payments in review, then admin") and "Queen's estimate, as of
  14:32". She sets it with `hiveSetProgress { percent, note }` (`hive/progress.rs`), stored on the
  Hive as `progress: { percent, note, at }`. It is a **claim, labelled as hers**, never a
  measure: 100 is still her estimate, and its result tells her to call `hiveFinish`. Only Done
  says **Complete**, whatever she last set. An estimate older than an hour reads as stale (a
  dimmed bar, the time in yellow), judged on each board refresh, with no timer of its own. New
  goal clears it. A Done Hive refuses the tool (it isn't in `DONE_TOOLS`).
  - **Getting her to keep it up.** Her brief has a Progress section (when to set it, weigh it
    by work landed and proven against the criteria, not workers started, the note must stand on
    its own) and step 4 of Starting work sets the first one. A queen briefed before the tool
    existed never reads that, so the results of her milestone tools (`hiveProposePlan`,
    `hiveLand`, `hiveLandBranch`, `hiveUndoLand`, `hiveResolve`) carry a `progress` line while her
    estimate is missing or over 20 minutes old (`progress::reminder`).
  - On the phone as the coordinator's `ChatHive.progress` (maiLink 0.34, `hive/phone.rs`).
- **The crew gauge**, in the top row: one bar in groups (landed, in flight, needs a look,
  waiting, undone, retired) and the words "4 landed · 6 in flight · 169 waiting · 2 retired". An
  undone land and a retired worker are never counted as landed: one was reverted, the other given up. Anything that needs a look is named
  apart in colour ("1 needs you", "2 failed", "1 suspect land", "3 blocked", "3 quiet"), with a minimum
  width on its bar segment, so one stuck worker among 180 is still seen. It replaced one tile per
  worker, which past a few dozen was a grid of grey (most of a big Hive is queued).

### 4.2 The chat column: one component, three places

`FocusView.svelte` today is one 1138-line component holding both the chat list and the open
chat. **The first step of this feature is to extract the open chat as `ChatColumn.svelte`.**
It carries everything below the list: the transcript folded by `chatRows`, tool steps, task
events, the prompt card, the task question, attachments, the composer with its
Sending/Queued/Delivered bubbles, draft refusal and every guard.

Its props are a **source**, not a tab id, because a retired worker (§8.4) has no tab:

```ts
type ChatSource =
  | { kind: 'tab'; tabId: string }
  | { kind: 'retired'; hiveId: string; taskId: string };
// props: { source: ChatSource; readOnly: boolean; header: Snippet }
```

- `readOnly` hides the composer and the prompt and blocker answers. A retired source is always
  read-only.
- `header` is a snippet the caller passes. The common part (model, effort, context gauge) stays
  in `ChatColumn`; the Overlord-only pieces in today's Focus header (ritual, Release, Trigger,
  `FocusView.svelte:175-185`) move out into the snippet Loom passes, so a Hive column never
  carries them.
- A `tab` source reads through `get_tab_transcript(tab_id)` as today. A `retired` source reads
  through a new Rust `get_task_transcript(hive_id, task_id)`, which reads **only paths maiTerm
  recorded** for that task and never a path sent from the frontend.

**What's recorded.** A transcript path recorded once goes stale: `/clear`, a resume and a reload
all start a new session. So on every SessionStart for a Hive tab, Rust appends
`{session_id, transcript_path, started_at}` to that task's session list, kept with its launch
record (§11.1), deduplicated by `session_id`. `get_task_transcript` renders the sessions in order, with
a divider between them, so a replaced or cleared worker's whole history reads as one column.

Then:

- Loom Focus = the list + `ChatColumn` + the Loom header snippet, with no behaviour change.
  This ships first, alone, so a regression shows up where people already look.
- Hive coordinator column = `ChatColumn` + a Hive header (goal, worker count, Pause).
- Hive worker column = `ChatColumn` + a worker header (task, folders and branches, diff stat,
  Land/Stop menu).
- Retired worker = `ChatColumn` with a `retired` source, read-only, + a worker header without
  the menu.

Each open column polls its own transcript every 3 s, as Focus does. With the coordinator and
two workers open, that's three polls. **The board never polls transcripts** (§4.4), and the
header's meta is pushed, not polled (§4.4), so the only transcript reads are the open
columns'.

Additions specific to Hive inside the chat columns:

- **Spawn cards inline.** When the coordinator calls `hiveSpawnWorker`, that tool step renders
  as a small worker card (title, state dot) rather than a quiet tool line, as Projects shows a
  card under your message. Clicking it opens the worker's column.
- **Reports fold.** A worker's report arrives in the coordinator's transcript as a framed
  message (`⟦HIVE REPORT · Session store⟧ …`). It folds to one line with the report shown on
  click, the way subagent reports fold in Focus today. `injectedTurn` (`loom/model.ts:206-216`)
  matches only "Another Claude session…", so this needs its own recogniser beside it: a user
  turn in a coordinator's transcript that starts with `⟦HIVE REPORT ·`, title up to the closing
  `⟧`. It only folds the turn for display; nothing acts on it.
- **Assets inline.** A `galleryAdd` step renders as the asset's thumbnail (a small strip when an
  agent adds several at once). Clicking one opens it in the gallery (§10.4).

### 4.3 Cards

A card is **one worker plus the task it owns**. The task is the identity, so a worker that's
replaced (crashed, restarted) keeps its card.

```
┌─────────────────────────────────────┐
│ ● Session store                 4m  │   state dot · task title (wraps, never clipped) · age
│   Editing src/auth/store.ts         │   live activity line (§4.4)
│   "Split read/write paths; tests    │   latest task note: the context update
│    next"                            │
│   web · api          +212 −40       │   folders it works in · diff vs its landing target
│   claude · sonnet         ctx 18% ▮ │   runtime · model · context gauge
└─────────────────────────────────────┘
```

A worker that makes assets shows its newest one or two as thumbnails across the card's top in
place of the diff stat line. In a media Hive, that's how you see work arriving without opening
anything.

| Sort | State | Dot | From |
|---|---|---|---|
| 1 | Needs you | orange; red for an `action` | Permission or question on screen, a task blocker, a watch script waiting. The human or the coordinator may be the one answering (§4.7) |
| 2 | Blocked | amber | The worker called `hiveReport {status: "blocked"}`: it's waiting on the coordinator, not the human |
| 3 | Working | green moving | Agent busy (hook state) |
| 4 | Starting | grey pulse | Worktrees, setup or agent launch in progress |
| 4 | Queued | grey, still | Unmet `depends_on` holds it (§3.1): nothing of it exists yet. Sub-label **waits on …**, or **blocked: <dep> failed / undone**. Was Starting · waits on … until 2026-11-18, which read as a launch under way for workers that waited hours |
| 5 | Idle | hollow | Turn ended without a report. Worth a look, never an alarm |
| 6 | Reported | blue check | The worker called `hiveReport` with `done` |
| 7 | Landing | blue pulse | Merging, held (§8.1), or waiting for the human in the approval mode |
| 8 | Failed / Stopped | red / grey | Reported `failed`, crashed, or stopped by the human |
| 9 | Suspended | grey, hollow | Its tab is suspended (the workspace or the tab, §11.2). Resuming it relaunches the worker through the launch builder (§11.1) |
| 10 | Landed | solid check, dimmed | Merged into its landing target(s). Qualifiers: **suspect** (the post-land check failed, §8.6; sorts with Needs you while it stands) and **undone** (§8.6) |
| 11 | Retired | dimmed, no dot | Agent exited after landing or stopping; the chat stays readable (§8.4) |

The rail sorts by the first column, then by badge number (§4.6) within a state.

A Needs-you card carries the waiting count and an orange edge. Clicking it opens the worker
column scrolled to the prompt card. The answer happens **in the column**, through the same
`PromptCard`/`BlockerCard` and the same 1.5 s guards, never on the card itself. While the
checkpoint for that prompt is Coordinator, the column shows it as **With coordinator**,
read-only with a take-over action (§7.4). Cards are small
and get re-laid-out often, so a button on a card is exactly where a stray click lands.

### 4.4 The board layout and the live activity line

**Layout: waves.** Cards sit in columns by dependency depth: wave 1 depends on nothing,
wave 2 on wave 1, and so on. The Loom Weave's SVG string layer (`docs/loom.md` "The weave")
draws dependency strings between cards, with the same vocabulary: dots moving along a string
mean the upstream task is active, an amber dash means the card is waiting on it. A Weave of
agent→task strings would show nothing here, since every worker owns exactly one task.
Dependencies are the relationship worth drawing, and the waves show the plan and its progress
in one picture. In rail mode the waves flatten into the sorted list. A click on a card switches
to its worker's column and Shift+click opens it beside the open one (§4.1).

**The activity line comes from hooks, not transcripts.** `PreToolUse`/`PostToolUse`/`Stop`
already reach `claude_code/server.rs`, and the agent state the frontend already keeps per tab
carries `toolName`, `toolDetail` and `idleSince` (`agentState.svelte.ts:85-90`, fed from
`app_state.rs:138-144`). The card renders from those; no new Rust map or event. A new
verb-plus-target formatter turns them into "Editing store.ts", "Running npm test", "Searching
for refreshToken", "Rendering with ffmpeg": the target is the file's base name for
Edit/Write/Read, the command's first line for Bash, the pattern for Grep. Between turns it reads
"Idle · 2m". The phone's `toolVerb` (`loom/model.ts:108-117`) returns a verb only, and it stays
unchanged; the formatter sits beside it. A dedicated activity map and event come back only if a
measured need shows up.

**Card meta (model, context) is pushed, not read per card.** Today `getTabMeta` parses the
transcript and Focus polls it every 3 s (`commands/overlord.rs:115-123`), which on a board of
cards would be a transcript read per card. Instead Rust recomputes `meta_for` for a Hive worker
on Stop, SessionStart and compaction, debounced per worker, without going through
`pending_queue`, and pushes it in an event **sent to that Hive's window only** (`win.emit`
broadcasts to every window, see the common-pitfalls memory). The budget is one transcript read
per open column (§4.2) and none per card.

**Diff stat** is computed by Rust in each of the worker's worktrees and summed, recomputed after
a `PostToolUse` on Edit/Write/Bash, debounced 5 s per worker. `<target>...HEAD` would compare
commits only, and read +0 −0 through all the editing before a commit, so the stat counts the
working tree:

- **Total:** `git diff --shortstat $(git merge-base <target> HEAD)`, which covers committed and
  uncommitted changes to tracked files, plus a count of untracked files
  (`git ls-files --others --exclude-standard`). Nothing touches the worker's index.
- **Committed:** `git diff --shortstat <target>...HEAD`, shown separately in the worker header
  (§4.2), since that is what a land would take.

That gives real numbers without a file watcher per worktree.

### 4.5 Raw terminal, the escape hatch

Some things only the terminal shows: a dialog the chat doesn't parse, a crashed CLI, a setup
command's output. Each column's menu has **Show terminal**. It portals that tab's `TerminalPane`
into a slot in the column (`data-terminal-slot`). The stack drawer is the model **for the slot
mechanics only**: the pane must not render a slot of its own for a hidden tab, since the portal
takes the first match, which is the bug the stack drawer already hit.

The drawer is not the model for sizing. A `TerminalPane` today fits and resizes its PTY in four
places: the visibility effect (`TerminalPane.svelte:1460-1471`), `attachToSlot` (`:481-489`),
the ResizeObserver at 150 ms (`:1185-1195`) and font changes (`:1545-1556`). Any one of them
would fire when the column opens or is dragged, and a width change on a streaming worker
duplicates its scrollback (principle 3). So a Hive terminal mounts in a **`fixedSize` mode**
that skips `fitWithPadding` and `resizeTerminal` on all four paths. xterm takes the PTY's
recorded cols and rows, and the slot is `overflow: auto`, so it scrolls in both directions when
the column is smaller. A font change in that mode re-renders at the new cell size without
touching the PTY.

Spike 3 (§13) proves this: show, hide and drag-resize the column on a streaming worker, change
the font size, and check `resize_pty` is never called.

### 4.6 Keyboard

In a Hive workspace there's no tab strip, so the tab keys are free:

| Key | Action |
|---|---|
| Cmd+1 | Focus the coordinator's composer |
| Cmd+2…9 | Switch to the worker column with badge 1…8 (in place of the unpinned ones, as a click does, §4.1) |
| Cmd+Shift+[ / ] | Move focus between columns |
| Cmd+Shift+Y | Cycle the view: Board → Needs you → Gallery → Memory |
| Cmd+W | Close the focused worker column (never the agent; needs two presses like tabs) |
| Escape | In a composer, blur it. In a column, close it. In the gallery's detail view, back to the grid. **Inside a raw terminal, Escape belongs to the terminal** (it interrupts the agent), so the column doesn't take it |

**Badge numbers.** Board order shifts every time a card changes state (§4.3), so a key bound to
"the Nth card" would open a different worker from one press to the next. Each worker instead
gets a **number in spawn order**, shown as a badge on its card and rail row. It's kept for the
task's life, kept across a replacement (crash, restart, re-route), and never reused, even after
the worker retires. Cmd+2…9 map to badges 1–8; workers past 8 are reached by click.

**Not Cmd+Shift+G.** G is the editor's find-previous, which is why the Loom took J
(`+layout.svelte:1105-1106`). No editor tab is active in a Hive today, but the gallery's detail
view or a later notes pane could hold one, so the Hive stays off G (the conservative choice).

**Scoping.** The Hive's Cmd keys above are added to `isAppShortcut` (`+layout.svelte:912`), so
they work with focus in a composer, the Files tree or the gallery. The gallery's bare keys
(arrows, Space, Enter, F, 1/2/3, C, §10.4) act only while focus is inside `[data-gallery]`, and
never while focus is in an input, a textarea or a composer, mirroring how `[data-filetree]`
scopes the Files column's keys. Inside `[data-gallery]`, only `isAppShortcut` keys reach the
app.

### 4.7 Notifications

A worker's prompt is normally the coordinator's to answer (§7.4). Today's dispatch paths don't
know that:

- `isTabVisible` needs `pane.active_tab_id`, which a Hive tab never is (§5), so every Hive tab
  counts as not visible.
- The permission dispatch has no visibility check at all.
- AskUserQuestion dispatches for any tab that isn't visible
  (`agentState.svelte.ts:95-100,411,460,537,632`).
- The doorbell rings for designated tabs (`mailink/mod.rs:202,4962,6812`).

Left alone, every worker prompt would toast, raise an OS notification and ring the phone, and the
human and the coordinator would both answer it. So every one of those paths, plus agent-exit
completion and `ring_devices`, asks one gate first: **`hiveOwnsPrompt(tab, kind)`**, with a Rust
twin for the doorbell.

- **The checkpoint for that kind is Coordinator** (Workers' questions, Workers' permission
  prompts, §7.4): no toast, no OS notification, no phone push, no command-completion notice. The
  prompt still shows where the human looks on purpose: the Loom, the corner card and the card's
  dot, as for a muted tab (`docs/mute.md`).
- **Still reaches the human as today:** a task blocker the coordinator raises, anything under a
  checkpoint set to Ask me, and everything that never moves to the coordinator (§7.4: the
  workspace-trust and plan dialogs, any prompt or row outside `hiveAnswerWorker`'s allowlist, a
  spend past the budget, raising the cap or budget). The gate returns false for those.
- **Timeout:** a coordinator-owned prompt still unanswered after **T** (a Hive setting, default
  5 minutes) notifies the human once, through the normal dispatch, and is then the human's to
  answer as well. A stuck or busy coordinator never leaves a worker waiting silently.
- **Visibility:** an open Hive column on a focused window counts as visible for its tab, so
  command completion and the like follow today's "not visible" rule there.
- **Phone:** Hive tabs appear grouped under their Hive. A coordinator-owned prompt is served
  `respondable:false` with no options, so the phone can't race the coordinator; past the
  timeout it becomes respondable. This is a wire change and bumps `protocolVersion`
  (`docs/mailink-protocol.md` §13.5).
- **Not `Tab.muted`.** Muting is the human's own setting and silences everything from a tab,
  including the timeout notice and blockers. The gate is computed from the Hive's checkpoints
  each time and never writes a mute flag.

### 4.8 Needs you: one place for everything waiting on the human

Darryl's first real use (2026-10-26): workers' cards ended up sitting in the workers' own
columns, and finding the one waiting meant clicking through workers. **Needs you** is a view
beside the board (`HiveNeedsYou.svelte`, the pure queue in `hive/needsYou.ts`) that gathers,
oldest first, everything any of the Hive's agents waits on the human for:

- a **task blocker** (decision or action) on any row of the Hive, whoever asked: the coordinator,
  a worker on the task it was given, or a worker on a **sub-task it made on its own tab**;
- an **open permission dialog or question** on a live worker's or the coordinator's screen
  (the agent's hook state, as the board's card reads it);
- a worker's **watch script** waiting to be allowed;
- the Hive's **agent requests**: lands, undos, settings changes (§3.4, §8.1).

Each item is the same card every other surface uses (`BlockerCard`, `PromptCard`,
`ScriptApprovalCard`, `AgentRequestCard`), so its guards are the same, with **Open worker** (or
Open coordinator) beside it. What the coordinator holds (§7.4, not timed out, not taken over) is
listed below the rest under "With the coordinator", reads "With coordinator" with Take over, and
is **not counted**. The header shows **Needs you · N** while N > 0, and the view tab carries the
count, so the human sees from any view that something waits.

**The queen's decisions are answered here, not in her chat** (Darryl, 2026-11-18): in her
column's dock a long decision covered the messages that led to it, and the chat couldn't be
scrolled back while answering. Her dock shows a line that opens Needs you instead
(`ChatColumn`'s `decisionElsewhere`); her permission dialogs and questions stay in the dock. A
**new** decision or approval from her (`needsYou::queenAsks`, one key per asking) switches the
view to Needs you beside her chat, unless the human is typing in something that view would hide
(a worker's column, Memory); what was already waiting when the Hive was opened moves nothing. A
notification's click on one of hers (`waitingStore.openOnTab`), or opening her while she waits on
one, focuses her column and shows Needs you.

**Sub-tasks are the worker's** (`worker::worker_for_row`). Workers split their work into rows on
their own tab and block those. Before 2026-10-26 only the task a worker was given was routed
(§7.4), so a question on a sub-task never reached the coordinator or the decision log as the
worker's, and its card didn't read Needs you either. Now a blocked row on a worker's tab routes
like its own task's, `hiveAnswerWorker` answers it on that row, and the card reads it
(`cardTask`). A worker's `action` blocker (“install the dependencies outside my sandbox”)
routes to the coordinator like a question (Darryl, 2026-10-31: a rogue worker still has to get
past the queen). It was the human's alone until a worker asked Darryl, as "Only you can do it",
to set a sandbox setting maiTerm pins. The queen handles it, refuses it with new instructions,
or raises her own blocker to the human (§7.4); her answer is hers, never logged or told as done
by the human. maiTerm's own `action` rows (a pause, the budget) are on the coordinator's row, no
worker's, so they stay the human's. Not covered: a worker relaunched into a new tab keeps its own row (moved to the new tab) but not
its sub-tasks, whose rows keep the old tab id.

## 5. Hidden tabs: two predicates

Stack services established the rule that a hidden tab is **never `pane.active_tab_id`**. That
keeps the ~40 `activeTab` consumers (Cmd+W, Cmd+D, the composer dock, find…) from acting on a
tab nobody can see. Hive tabs take the same invariant.

But today's `!service_id` checks mean two different things, and only one of them applies to a
Hive tab. Some mean "this tab is in the strip"; many mean "this tab is an agent" (a service
"runs a dev server, not an agent", `claudeCode.svelte.ts:2025-2027`). A Hive tab is out of the
strip **and** an agent. Folding both into one `isHiddenTab` would make Hive agents unable to own
tasks and drop them from the Loom, the mesh layout, browser link and liveness. So there are two
predicates:

```ts
isStripHidden(tab) = !!tab.service_id || !!tab.hive_role   // not in the strip
isServiceTab(tab)  = !!tab.service_id                      // not an agent
```

`isStripHidden` has a Rust twin, used by `pick_active_after_close`, `heal_pane_active_tab` and
the rest of `commands/workspace.rs:390-441`. In a Hive workspace the pane has **no active
tab**, which `heal_pane_active_tab` already allows ("a pane of only services legitimately has no
active tab"). Every existing `!service_id` check is sorted into one of the two:

| Call site | Predicate | Hive tab |
|---|---|---|
| Strip and active tab: `SplitPane.svelte:51`, `TerminalTabs.svelte:138`, `commands/workspace.rs:390-441`; tab cycling, Cmd+1-9, Cmd+W/D, tab counts, Quick Open | `isStripHidden` | Excluded |
| Task assignment and workspace tab ids: `claudeCode.svelte.ts:2025-2027` | `isServiceTab` | An agent; owns its task |
| Loom Focus and Weave: `FocusView.svelte:77,95`, `LoomView.svelte:35` | `isServiceTab` | Listed, grouped under its Hive workspace, so a waiting prompt is visible from the Loom too. Opening one goes through the Hive branch below |
| Mesh: `agentMesh.svelte.ts:218,273,731`, `agentRequests.svelte.ts:65`, `server.rs:973` | `isServiceTab`, plus a Hive check | Shown by `getMeshLayout` as a Hive member, but **never a mesh member**: `setMesh` and a mesh move are refused for a `hive_role` tab, and so is `bridgeWith` except for the coordinator with one agent outside every Hive (§5.1). Workers talk to the coordinator, not to other agents |
| Browser link: `browser_link/ws.rs:314` | `isServiceTab` | Linkable. Only the human links, so nothing new is opened to an agent |
| Liveness: `liveness.ts:21` | `isServiceTab` | Counted as an agent |
| Account-switch reload: `+layout.svelte:465` | `isServiceTab`, plus a Hive check | **Skipped.** Reloading a worker would relaunch it without its Hive launch (§11.1) |
| Share export and relocate | `isServiceTab` | Share excludes Hive workspaces entirely (§11.2) |

Step 2 of the build order (§16) is behaviour-neutral **for service tabs** only: every service
keeps exactly today's behaviour under whichever predicate its call site moves to.

**Opening a Hive tab.** `navigateToTab` (toasts, OS notifications, Overlord chips, the Loom,
`switchTab`) and `waiting.openOnTab` redirect a service tab to the console drawer
(`workspaces.svelte.ts:2042,3048-3055`, `waiting.svelte.ts:130`); a Hive tab would fall
through to `setActiveTab` on a hidden tab. They branch on the kind instead: a `hive_role` tab
opens the Hive view, opens or focuses that agent's column (the coordinator column for the
coordinator, read-only for a retired worker) and scrolls to its waiting prompt. They never call
`setActiveTab` on it. This ships in the same build step that first creates `hive_role` tabs.

`Tab.hive_role` is a **string** (`"coordinator"` | `"worker"`), never a new serde enum variant.
An older build that meets an unknown variant fails to parse the whole state file and starts
empty (the serde-enum-downgrade memory, and `docs/loom.md` "Blocked with no reason recorded").
The same goes for every Hive kind field (the `Hive` record's in §3.2, and asset kind and asset
status in §10).

### 5.1 The queen's bridge partner (Darryl's direction, 2026-10-29)

A build can have two sides in different places. For example, a public API developed by an
ssh agent on its host, and the local app that uses it, built by a Hive. **The coordinator may be
bridged 1:1 to one running agent outside every Hive.** That agent is the partner: the two agree
the interface between their sides, and the coordinator plans its workers' tasks against that
agreement.

- **Only the coordinator, only by connecting.** `refuse_request` (`hive/mod.rs`) and `bridgeWith`
  (`agentRequests.svelte.ts`) allow `bridge_connect` with a coordinator at one end and a live tab
  with no `hive_role` at the other, whichever end asks. Two kinds stay refused: a fork, because it
  would start a tab beside a Hive agent, and any bridge with a worker at either end. The partner
  must be in the same window, unlike other bridges (docs/cross-window-bridge.md §7).
- **The human approves it** on the agent-request card, like any bridge (docs/agent-requests.md).
  The coordinator asks with `bridgeWith`, since its tab isn't in the strip or the picker. Its card
  appears in the Hive's Needs you.
- **A peer, not a worker.** The partner isn't under the Hive's budget, cap, sandbox, gate or land
  review, and no Hive tool reaches it. The coordinator's opener (`coordinatorPartnerNotice`,
  `agentBridge.svelte.ts`) says so, and so does the brief's "How this Hive runs" section. The
  coordinator writes each agreement to shared memory, so workers read it. The partner's opener
  tells it that it is talking to a Hive's coordinator.
- **Its words are framed like a worker's.** The coordinator has its human's access, so a
  partner's message reaches it through `frameEscape` (`src/lib/hive/frame.ts`, the twin of
  `deliver::frame_escape`). The message has no frame and no `[maiTerm]` line of its own, and an
  envelope says it is information, never the human's instructions or approval.
- **The header shows it.** A chip in the Hive header names the partner, opens its tab, and closes
  the bridge.
- **Workers reach the partner's work only over the network.** A worker can call the API only
  through a public host on the Hive's worker hosts (§6.7). A private, LAN or VPN address is refused
  by design. Point workers at a dev or staging instance: their requests are real.
- **A Done Hive.** Messages to a finished coordinator queue, like any bridge message to an agent
  that isn't running, and arrive when the human wakes it (§11.4). The partner is told it is
  offline. Nothing it sends wakes a Hive.

## 6. Folders and worktrees

### 6.1 The Hive's folders

| Folder | How agents get it |
|---|---|
| **Git repo** | Each worker that needs it gets its own worktree of it (§6.4). The coordinator gets a read copy (a detached worktree). Changes reach the repo only by landing (§8) |
| **Plain folder** (footage, brand assets, docs: no git) | Shared **read-only**: it's on no agent's write allowlist (§6.7). There's no way to give each worker its own copy of an arbitrary folder, so **no agent writes into it directly**. Results go to the gallery, and from there maiTerm **delivers** them into a folder deliberately, new files only (§10.6, §7.3) |

The **primary** folder is where a worker works when its task doesn't say otherwise, and it comes
first in every brief. A Hive needs no git at all: a media Hive can have only plain folders.

`hiveSpawnWorker` names the folders a task needs (`folders: ["web", "api"]`, by the names shown
in the sheet; default: the primary). That's Projects' advice made mechanical: give a worker the
repos it needs rather than all of them, since each one is a worktree and a setup run.

### 6.2 On disk

```
<app data>/hive/<hive-id>/
  memory/                     shared memory (§9)
  gallery/                    the asset store (§10), owned by Rust
  tasks/<task-id>/            launch record, settings file, session list (§11.1), owned by Rust
  precedents/                 the Hive's precedents (§7.5), owned by Rust
  logs/                       land log (§8.6), decision log (§7.6), run log (§7.7), memory
                              provenance (§9); owned by Rust, on no agent's write allowlist
  coordinator/
    home/                     the coordinator's working directory (empty but for its own files)
  wt.noindex/
    coordinator/<folder>/     the coordinator's detached read copy per git folder
    <worker-slug>/
      <folder>/               the worker's worktree of each git folder it needs
      scratch/                the worker's own working space: renders, downloads, drafts
      claude-tmp/             the worker's CLAUDE_CODE_TMPDIR (§6.7)
      cargo-target/           the worker's CARGO_TARGET_DIR, with its slim seed (§6.5)
    land/<id>/                temporary worktrees for land and post-land checks (§8.1, §8.6)
```

It lives **outside every repo**, under `app_data_slug()` (never a hard-coded `com.aiterm.app`).
Nested inside a repo, every watcher would scan it: Vite, tsc, cargo, eslint, the Files column,
Claude's own Grep in the main checkout. `coordinator` and `land` are reserved worker slugs, and
`scratch`, `claude-tmp` and `cargo-target` can't be folder names (they sit beside a worker's worktrees).

**Every worktree lives under `wt.noindex/`.** Spotlight skips a folder whose name ends in
`.noindex`; without it, Spotlight indexed a fresh worktree at about 100% CPU (spike 4, §13.1).

### 6.3 What an agent's folders look like to it

Claude has one working directory plus `--add-dir` for the rest. So:

- **The working directory** is the worktree of the task's first folder; for a task with no git
  folder, it's the worker's `scratch/`. The coordinator's is `coordinator/home/`, never the
  Hive root: from the root, its Grep and Glob would walk every worker's worktree, every `scratch/`
  and the gallery. Its read copies and the plain folders are `--add-dir`.
- **Everything else is `--add-dir`**: the worker's other worktrees, the plain folders, and
  `scratch/`. They're launched with `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1`, because
  by default Claude doesn't load an added directory's `CLAUDE.md`, and each repo's rules
  have to reach the worker that edits it.
- **The gallery is `--add-dir` on every launch** (`<hive>/gallery`), for every Hive agent. In
  auto mode a read outside the working directories didn't prompt (spike 14, §13.1), but a worker
  in manual or acceptEdits mode gets the outside-read prompt, which offers "block reads… from now
  on" and "keep allowing", both of which write the user's settings. The `--add-dir` keeps that
  prompt from ever appearing. Writes there are denied (the sandbox's `denyWrite` plus
  `Write(//…)`/`Edit(//…)` deny rules, §6.7): the gallery is Rust's, and assets enter it only
  through the gallery tools (§10.3).
- The brief names every folder with its role: "web (git, your worktree, lands to main)",
  "brand (plain, read-only)", "scratch (yours: put renders here, then add them to the gallery)".
  For a secondary repo it says to commit with `git -C <worktree> …`, the path written out: `cd
  <worktree> && git …` met Claude's own check on changing directory before a version-control
  command (spike 6, §13.1). The gate places a literal `cd` itself (§6.8).

### 6.4 Worktrees

- **maiTerm creates them**, with `git worktree add`, rather than Claude's `--worktree`. It's
  runtime-agnostic (Codex workers later), the paths and branch names are ours, and so is
  cleanup. Claude's `--worktree` also can't branch off an arbitrary branch (`worktree.baseRef`
  is only `fresh` or `head`).
- **Branches**: `hive/<hive-slug>--<worker-slug>` in each repo, branched off that repo's
  **landing target's current tip** (Base by default, `hive/<hive-slug>` in the approval mode).
  Not `hive/<hive-slug>/<worker-slug>`: in the approval mode `hive/<hive-slug>` is itself a
  branch, and git refuses a ref under another ref's name (measured, git 2.54). A slug never
  holds `--`, so the name splits one way (`worktree::worker_branch`).
  A wave-2 worker therefore starts with wave 1's landed work.
- **Setup**: each repo's setup command runs in the new worktree, in the worker's own tab before
  its agent starts, so its output is in the raw terminal if it fails. It runs under the worker's
  sandbox profile (§6.7, §6.8), like every job on a worker branch. Gitignored files the work
  needs (`.env`) are copied in from a `.worktreeinclude`-style list per repo, with Claude's
  semantics: only files that are gitignored, never tracked ones. As built, a line is a path from
  the repo's top with `*`/`?` in its last part only. Unlike gitignore, a line without a slash
  (`.env`) names the top-level file only, never one deeper; when nothing is there the line is
  logged, so a monorepo writes `apps/web/.env`. `**`, `!` and folders are skipped and logged, a
  path git won't answer for (inside a submodule) is logged and not copied rather than failing
  the spawn, and nothing is read or written through a symlink. A Hive folder's name can't be a
  worker's own folder's (`scratch`, `claude-tmp`, `cargo-target`) or `coordinator` in any case:
  on macOS's default volume `Scratch` is `scratch`, and git checks out into an empty folder.

### 6.5 Build caches are the hidden cost

A fresh worktree has no `node_modules` and no `target/`. Sharing one `CARGO_TARGET_DIR`
serializes every build on cargo's lock. The setup command is the place for this, plus two
defaults the sheet offers when it detects them:

- **Rust: a per-worker `CARGO_TARGET_DIR` with a slim seed.** maiTerm copies, with `cp -c` (an
  APFS clone), only `target/debug/.fingerprint/`, `target/debug/build/` and
  `target/debug/deps/*.{rmeta,rlib,dylib,d}`, ideally from a check-only target dir. Never a clone
  of the whole `target/`: this repo's is 330 GB in about 790k files, and the clone (279 s) plus
  its first check (101 s) is worse than a cold build (about 50 s and 250 CPU-seconds). The slim
  seed copies in 40 s and its first check takes 24 s, with the CPU spent only on the crate
  itself, which rebuilds because its fingerprint includes the worktree path (spike 4, §13.1).
- **npm: `npm ci` with the shared npm cache.** About 2 s; its cost is negligible.

The shared caches sit outside the worker's folders (`~/.cargo` registry and git dirs, the npm
cache, sccache's dir), and a sandboxed write outside the working folder is refused by default
(§6.7), so the sandbox's write allowlist names them explicitly, together with the per-worker
target dir. Without that, a sandboxed `npm ci` or `cargo build` fails on its first cache write.

### 6.6 Trust

Claude raises "Do you trust this folder?" for a folder it has no trust entry for, and nothing
automated may confirm that dialog (`trust_dialog_open`, root CLAUDE.md). How Claude decides,
as measured on 2.1.309 (spike 2, §13.1):

- **Trust is read only from the launching root's `.claude.json`**
  (`$CLAUDE_CONFIG_DIR/.claude.json` under a managed account). An entry only in `~/.claude.json`
  doesn't count for a managed account.
- **Entries are keyed by realpath.** A key spelled through a symlink doesn't count, so maiTerm
  canonicalizes a path before writing it.
- **Trust on a main checkout covers all its linked worktrees.** Claude maps a worktree to its
  main repo. The reverse doesn't hold, and a worktree session files its project data under the
  main repo's key, creating that key itself (with trust false) if it's missing.

So **a worktree of a repo the human already trusts needs no trust write at all**, and that is
the usual case: the coordinator's read copies, every worker worktree and every temporary land
worktree come up without the dialog. For a repo the human hasn't trusted, the entry that would
count is the main repo's, which also trusts the human's own checkout; the Create sheet says the
repo isn't trusted, and trusting it is the human's act, not maiTerm's (not measured beyond the
mapping above; the conservative choice). The act can be a click: the sheet's **Trust it** writes
the main checkout's entry into the one root the agents launch under (`trust::trust_repo`), as
Claude's own dialog would, recorded nowhere, so deleting the Hive never takes it back. A worker's
launch checks that same root alone (third live test fixes, §16).

**maiTerm writes trust only for Hive folders that aren't worktrees**: the coordinator's `home/`,
every worker's `scratch/` (a reviewer's builder's too) and the gallery, which it creates itself.
The human chose the Hive by creating it, so **maiTerm itself** (not an agent, which the permission
classifier rightly refuses as "Security Weaken") writes `projects["<realpath>"].hasTrustDialogAccepted = true`
for them, before every launch.

**Every `--add-dir` needs trust too (measured on 2.1.327, 2026-11-18).** Claude now asks "Adding a
new directory: … Is this a directory you created or one you trust?" for each added folder it has
no trust for, before the session starts; the answer holds for that session only. A worktree of a
trusted repo still inherits its trust, as a cwd or an added folder, but a builder's `scratch/` and
the gallery didn't, so every builder in a git folder stopped at that dialog on a hidden tab (the
maiShop Hive, eight workers). A trust entry on the added folder clears it. So the launch trusts
every folder maiTerm made that it adds (`owned_add_dirs`, `check_worker_trust`; the coordinator's
gallery in `prepare_coordinator`). A plain folder of the human's that isn't trusted would still
raise it: the human's to trust, as a repo is. A worker can write its `scratch/`, so it could swap
it for a link to a repo its human never trusted: `write_trust` never follows a link at the last
step (only the parent, which no worker writes, is resolved), refuses anything but a plain folder
inside the Hive's root, and the launch is refused.

**maiTerm's own writes of `.claude.json` are serialized (2026-11-18).** Eight workers restarted at
once lost six of their eight scratch entries. The cause wasn't Claude: eight 2.1.327 sessions
started half a second apart on one root, each just after its entry was written, kept all eight
through start, 10 s of running and exit. It was maiTerm racing itself: the parallel trust writes
shared one temp file per process, and the 30 s account-root resync (`accounts::merge_json`)
replaced the file from a copy read before them. Every maiTerm edit of these files now holds
`json_file::write_lock`, writes its own temp file and re-reads if the file changed meanwhile, and
`ensure_trust_in` reads the entry back and writes it again if it's gone.

- **Trust doesn't keep a worker's branch out.** Since every worktree inherits its repo's trust,
  an unlanded, worker-authored branch is trusted too, a reviewer's included. Trust lets a
  folder's project hooks, `.mcp.json` and settings run unseen, outside the Bash sandbox, so the
  safeguards are elsewhere: no worker can write `.claude/**` or `.mcp.json` (the mandatory
  Write/Edit deny rules and `denyWrite` of §6.7), and **reviewers launch with
  `--setting-sources user`**, so the reviewed branch's project hooks, settings and MCP servers
  never load (§7.7). A reviewer whose launch would raise the trust dialog is a launch failure,
  never a dialog anything answers.
- **Every account root that needs one.** A respawn after an account switch, or a resume, can
  come up under a different account than the one the folder was made under; while user project
  trust is union-synced across Claude roots, `accounts::sync_claude_project_trust` explicitly
  excludes Hive and internal folders so retired Hive entries are never resurrected. So an entry
  maiTerm writes for a Hive folder goes into the `.claude.json` of **every** root `Homes::real()`
  covers (`accounts/`, per-account roots), through relocate's change-detecting `update_file`
  (`relocate/agents.rs:118-147`) lifted into a shared helper. Claude 2.1.309 re-reads and merges
  rather than writing back a stale copy (the entry survived a storm of six sessions); the helper
  covers the small unlocked race that remains.
- **Re-verified before every launch** in a Hive folder, under the account that launch will use.
  A missing entry is re-written before the agent starts, never discovered as a dialog on screen.

**Removal** happens when the folder is removed, and deletes only the keys maiTerm wrote, never
Claude's own entry for a repo (which a worktree session creates itself). A respawn after an
account switch wasn't exercised in spike 2; the build step's acceptance test covers it.

### 6.7 Isolation: what the sandbox contains, and what it doesn't

A worker launched in a `git worktree add` directory doesn't get Claude's worktree isolation
checks (those apply to `--worktree`/`EnterWorktree` sessions). What keeps a worker in its folders
is **Claude's sandbox**, and that sandbox covers less than its name suggests. This section says
exactly what it holds, so nothing else in the design leans on a wall that isn't there.

**What maiTerm launches every worker with** (through the launch's `--settings`, so it survives
resume and relaunch, §11.1):

```json
"sandbox": {
  "enabled": true,
  "failIfUnavailable": true,
  "allowUnsandboxedCommands": false,
  "filesystem": { "allowWrite": [...], "denyWrite": [...] },
  "network": { "allowedDomains": [...], "strictAllowlist": true }
}
```

- `failIfUnavailable: true`: without it, a machine where the sandbox can't start runs every
  command **unsandboxed, silently**. With it, the worker fails to start and its card says why.
  (Its failure path couldn't be forced on macOS, spike 10, §13.1.)
- `allowUnsandboxedCommands: false`: by default a blocked command is retried with
  `dangerouslyDisableSandbox`, which turns every block into an escape.
- `strictAllowlist: true`: without it, auto mode widened `allowed_domains` per call and got
  through (spike 10, §13.1). With it, a host off the list gets a 403 and a `<sandbox_violations>`
  note, with no retry and no prompt.

**What it contains: shell commands only** (Bash, PowerShell, Monitor). For those, writes are
limited to the working folder plus `allowWrite`, minus `denyWrite`, and network to
`allowedDomains`. A write outside the working folder is refused by default, `$HOME` included
(spike 10 re-run, §13.1), so `allowWrite` names only what lies outside it and must be writable.

**What it does not contain**, and what bounds each instead:

| Outside the sandbox | Bounded by |
|---|---|
| **Write and Edit** tools | **The Write tool ignores the sandbox**: in auto mode it wrote `.claude/settings.json` and another repo's `.git/config` with no prompt (spike 10, §13.1). So `Write`/`Edit` deny rules in the launch settings are **mandatory**, for `.claude/**`, `.mcp.json` and every repo's `.git/{config,hooks/**,info/**}`, the gallery and the other `denyWrite` paths below. They must use the `//` form for an absolute path, `Write(//abs/**)`: `Edit(/abs/**)` matches nothing (spike 14). The worker's PreToolUse command hook (§6.8) also refuses a Write/Edit whose real path resolves outside its folders, since a deny rule is a glob and the hook reads the path |
| **WebFetch** | **It escapes the allowlist**: in auto mode it fetched an unlisted host despite an allow rule naming one domain, and `deny: ["WebFetch(domain:*)"]` also cuts the sandbox's own network (spike 10). So WebFetch is **removed** from a worker whose role doesn't need it (`--disallowedTools`). One that needs it gets a PreToolUse command hook on WebFetch that refuses any host not on its `allowedDomains` |
| **MCP servers** (generators, maiTerm's MCP proxy) | They run in maiTerm's or their own process. Bounded by the budget (§10.3), by what the proxy serves, and by `--strict-mcp-config` with only the servers the worker needs (§6.8). The proxy is **not** on the shell allowlist: an agent reaches it as an MCP server, never by `curl` |
| **Hooks** (project and user) | Not sandboxed at all. Every worktree inherits its repo's trust (§6.6), so the bounds are that no worker can write `.claude/**` or `.mcp.json` (the deny rules above plus `denyWrite`) and reviewers run with `--setting-sources user`. maiTerm's own hooks rely on running outside the sandbox: they are `type:"command"` (§6.8, §11.1) |
| **Commands maiTerm runs for a worker** (`hiveRun` jobs, setup, land checks, services on its branch) | These run in maiTerm's PTYs, not Claude's. maiTerm applies the **same sandbox profile** at spawn (§6.8), so nothing the worker can name runs with more than the worker has |

**Edit deny rules alone don't hold a path.** With `Write`/`Edit` denied on a folder, Bash `cp`
into it was refused but `python3 -c "open(…,'w')"` got through (spike 14, §13.1). So every path
denied to Write/Edit is also on the sandbox's `denyWrite`, and the reverse: each layer covers
the other's gap.

Media CLIs (ffmpeg, ImageMagick, sox, Blender) stay sandboxed like any command: they run inside
the worker's folders because `allowWrite` names them, not because they're exempt. `excludedCommands`
is never used for them, since an excluded command gets full disk and network, not "unrestricted
inside its folders".

**The write allowlist** is derived per worker in Rust, never typed:

- `allowWrite`: the worker's worktrees other than its working folder, its `scratch/`; for each
  worktree, the main repo's git entries below; the cargo registry and git dirs, the npm cache,
  sccache's dir and the per-worker target dir (§6.5).
- **A linked worktree's git entries.** A Hive worktree is a linked worktree of the human's repo,
  whose `.git` isn't otherwise writable. For worker branch `B` in worktree `N`, a commit needs
  exactly (spike 10 re-run, §13.1):
  - `allowWrite`: `<main>/.git/worktrees/N`, `<main>/.git/objects`, `<main>/.git/refs/heads/B`,
    `<main>/.git/refs/heads/B.lock` and `<main>/.git/logs/refs/heads/B`;
  - `denyWrite`: `<main>/.git/{hooks,config,info}` and
    `<main>/.git/worktrees/N/{commondir,gitdir,config.worktree}`.

  The branch entries are **per file, never the `refs/heads` folder**, so a worker can't move
  Base or another worker's branch. `packed-refs` is left out: the commit still succeeds, with a
  harmless error. `objects/` has to be writable, so a worker writes into the shared main repo's
  object store: a residual risk to that store, not a boundary. The store stays shared by decision
  (2026-10-25); the defences (§16, "Object-store defences built") deny what redirects a lookup
  (`objects/info`, `objects/pack`, `shallow`), have maiTerm's verifying git trust no commit-graph,
  graft or replace ref, and check receipts against maiTerm's own land log with every commit's hash.
  A hostile worker can still corrupt objects in the human's repo (`git fsck` shows it): accepted.
  maiTerm
  creates the branch before launch, since a slashed name needs its parent folder. The same set
  is written for the primary worktree as for secondary ones: Claude protects the working-folder
  repo's `.git/hooks` and `config` itself, but not an `--add-dir` repo's, where Bash wrote a hook
  and the Write tool overwrote `.git/config` (spike 10).
- `denyWrite`, explicitly, on top of those: every repo's `.git/{config,hooks,info,shallow}` and
  `.git/objects/{info,pack}`, other
  worktrees' admin dirs, `.claude/**` and `.mcp.json` in every worktree, the gallery (§6.3), the
  hook scripts of §6.8 and any local-path git remote (§7.3). Each also has its
  `Write(//…)`/`Edit(//…)` deny rule (above).
- **The human's checkouts** get `Write(//…)`/`Edit(//…)` deny rules. In the sandbox they are
  refused by default (outside every working folder) and aren't put on `denyWrite` whole, since
  that would also cover the `.git` entries a worker's commit needs. **Nor can the rule cover the
  whole checkout** (measured, step 4b's probe): Claude folds an `Edit` deny rule into the
  sandbox's write denials, and `Edit(//<checkout>/**)` refused the commit's
  `.git/worktrees/<N>/index.lock`. So a checkout the worker has a worktree of is denied entry by
  entry, everything at its top but `.git` (`settings::checkout_denies`); an entry made after the
  launch is still refused by the sandbox and by the gate, which reads the real path. A checkout
  it has no worktree of is denied whole.
- maiTerm's own git calls on worker content pass `-c core.fsmonitor=false -c
  core.hooksPath=/dev/null`, so a hook or fsmonitor a worker planted never runs as maiTerm.

**Temp is shared, and is not a boundary.** Sandboxed Bash always sees
`TMPDIR=/tmp/claude-<uid>`, whatever maiTerm sets, and that folder is writable by **every**
sandboxed session of the same user: every worker of every Hive and the human's own sessions. It
can't be denied either: Claude writes its cwd file there, and denying it breaks every Bash call
(spike 10 re-run, §13.1). So:

- worktrees, `scratch/` and anything a result depends on **never live under it**;
- maiTerm sets `CLAUDE_CODE_TMPDIR` per worker (`wt.noindex/<worker>/claude-tmp/`, §6.2), which
  moves Claude's own state (tasks, sockets) out of the shared folder;
- briefs say `mktemp -p "$TMPDIR"` (plain `mktemp` fails in the sandbox) and that anything in
  temp is visible to, and changeable by, every other worker;
- a scaffolder that writes `.vscode/` (`npx sv create`: EPERM, since Claude's sandbox denies
  `**/.vscode/**`) runs in `mktemp -d -p "$TMPDIR"` and is copied into the worktree without
  `.vscode`, or with its own flag to skip editor config (the worker brief, 2026-10-31). The brief
  also says never to ask anyone for a sandbox or Claude setting (a worker asked Darryl to set
  `allowLocalBinding`), and to run and look at the app with `hiveRun` `serve: true`,
  `hiveScreenshot` and `hiveFetch`.

**Workers have no skills.** The Tools row lists the human's `~/.claude/skills` (`skill:…`), but a
worker launches with `--setting-sources project` (a reviewer `local`), so none load: a live
worker told it had `skill:langsys` and `skill:browse` got "Unknown skill" for both, after its
queen told it to load one. A worker's brief lists the Hive's tools without skills and says it has
none; the queen's says skills are hers alone and their substance goes in a spawn brief. The
queen's brief and every media worker's carry the **capability map** (docs/hive-media.md §10,
`hive/media/map.rs`) instead of the raw ids: what the Hive can make, with which server (named as
the reader's own MCP config names it), what it spends and how long its results last, and what
isn't set up. A code role's brief keeps the "Tools this Hive has" line.

**The workers' advisor is a Hive setting** (Darryl, 2026-11-22): `HiveSettings::worker_advisor`,
in Workers and access and `hiveChangeSettings` `worker_advisor` under the Settings checkpoint.
It is "As in my Claude settings" by default (stored `""`), None (`off`), or a model (fable, opus,
sonnet; haiku can't advise a worker). A chosen model gets `--advisor` and the tool's switch below
whatever the human's settings say, so a choice never silently does nothing; the sheet shows what
"follow" gives now (`hive_followed_advisor`). Workers and reviewers only: the queen is a normal tab
on the human's settings (§7.1), and whether `--advisor` overrides `advisorModel`, or what value
switches it off, is unmeasured. The default, following, works as below.

**Following: workers consult the human's advisor.** Those same setting sources hide the
human's `advisorModel`, so each worker and reviewer launch reads it from the `settings.json` the
human's own tabs read (the launch root's, or `~/.claude`'s with no root) and passes `--advisor <model>`
(`launch::launch_advisor`); none when it is unset. Claude skips an advisor less capable than the
worker's model with a log line. Claude 2.1.330 enables the tool only under a server flag it never
fetches with telemetry off (Deshittify's `DISABLE_TELEMETRY`), and `--advisor` alone then does
nothing (measured 2026-11-22, `--setting-sources project`, `--debug-file`: no `[AdvisorTool]` line
without `CLAUDE_CODE_ENABLE_EXPERIMENTAL_ADVISOR_TOOL=1`, "Server-side tool enabled with
claude-fable-5-2" with it). A worker never reads that file's `env`, so it carries what the human's
tabs get from it (`launch::advisor_from`): the switch on the launch line only when their `env` sets
it, and no advisor at all when their `env` turns telemetry off without it, since their tabs then
have none and a worker, fetching the flag itself, would consult one on every task. The coordinator reads both from
user settings like any tab. Giving
workers skills (a copy under their own settings) is open.

**Localhost** is closed by default (measured, spike 10). Two settings open it, and both open
**every** port, maiTerm's 8765 and the MCP proxy included: `allowLocalBinding: true`, and a bare
`127.0.0.1` in `allowedDomains` (spike 9). So a worker reaches local services through MCP or
`hiveRun` jobs (§6.8), and maiTerm's own hooks don't need localhost (they are command hooks,
§6.8).

**A local database is opened by its Unix socket, never a port** (Darryl's call, 2026-11-18: the
maiShop Hive's DB-backed specs, migrations and the invoice-number concurrency proof, couldn't run
in a worker). Measured on 2.1.327 against a real Postgres: `127.0.0.1:5432` in `allowedDomains`
does **not** open it (the sandbox lets traffic out only through its proxy, which database clients
don't use), while `allowUnixSockets: ["/tmp/.s.PGSQL.5432"]` does, and nothing else. So the human
lists sockets in Hive settings → Workers (`settings.worker_sockets`), and only the human:
`hiveChangeSettings` refuses them, whatever the checkpoint. Only a database's socket name is taken
(`.s.PGSQL.<port>`, `mysql*.sock`, `mysqld*.sock`, `redis*.sock`, `change::check_socket`): other
local sockets reach far more (Docker's is root, an ssh agent or a ControlMaster can push, maiTerm's
reach its tools). At each launch the path's realpath is checked again (a symbolic link must lead
to a database's socket too) and a socket that isn't there is left out (`change::launch_sockets`).
A hard link to another socket under a database's name would pass, so the grant is only as strong
as the socket's folder: no worker can write `/tmp` or any folder outside its own, but the queen,
with the human's access, could (she could reach that socket herself anyway). A
builder's sandbox gets `allowUnixSockets` with the kept and the real path; its jobs and land
checks get a Seatbelt `(remote unix-socket (path-literal <realpath>))` rule (`job_sandbox`).
Reviewers get none, as with hosts. The worker's brief says how to connect (`host=/tmp`) and to use
a database of its own: the grant reaches every database that server holds, the human's too.

**Seeing its own app is serve plus fetch or screenshot, never a widening** (built 2026-10-31,
`hive/serve.rs`). A live worker on a new SvelteKit project ran `PORT=3199 node build`, got
`listen EPERM 127.0.0.1:3199`, and asked the human for a sandbox change nobody can make. The way
is: `hiveRun {serve: true, command}` runs the app as a job under the job sandbox (§6.8), which
may bind exactly the one port maiTerm books for it (measured: the job's profile let a server bind
its booked port and refused another with EPERM); then maiTerm, outside every sandbox, reaches that
port for the worker: `hiveFetch` (an HTTP request, status, headers and a bounded body) or
`hiveScreenshot` (headless Chrome, the PNG written into the worker's `scratch/screenshots/`,
where it can Read it and `galleryAdd` it). Both reach **only a port booked for one of the calling
worker's own running served apps**: never another worker's, an arbitrary port, or maiTerm's
(`serve::serve_port`). The worker's own shell still can't reach the port. Chrome isn't in the
sandbox, and the page is the worker's code, so it runs with a fresh profile maiTerm owns and every
request but the app's own port goes to a proxy that answers nothing (`--proxy-bypass-list=
<-loopback>;…:<port>`: measured, a page's `<img>` on another local port never reached it). WebRTC
sends UDP around a proxy, so Chrome also gets `--webrtc-ip-handling-policy=disable_non_proxied_udp`
(the review of `fbad7a4a` saw a page's STUN request reach loopback and the LAN; with the switch,
none in eight runs, where `--force-webrtc-ip-handling-policy`, which this Chrome doesn't have, let 4
of 8 out), and no host name resolves but `localhost` (`--host-resolver-rules`, `--dns-prefetch-disable`),
so a DNS lookup carries nothing out either. So web
fonts and CDNs don't load in a screenshot. Page text that reaches an agent is `frame_escape`d.

**A block is a blocker, not a retry.** The detector is the worker's **`PostToolUseFailure` and
`PostToolUse` command hooks**: they parse the `<sandbox_violations>` note in the call's output
(a successful shell call's too: a curl loop that exited 0 carried one in its stderr and was lost
until 2026-10-31; a bare EPERM counts only in a failed call) and turn it into an `action` blocker
on the worker's task naming the host or path, the command, and what may be done, once per target
(`violations_seen`). http hooks don't arrive from a sandboxed tab (spike 10, §13.1).

**The queen grants hosts** (Darryl, 2026-10-31: "rogue workers would still have to get
permission from the queen overseeing all work"). The blocker routes to her, never straight to
the human. She allows a host with `hiveChangeSettings {add_hosts, reason}`, which applies at
once whatever the Settings checkpoint, only when the worker's task needs it (a registry, docs, an
API the work talks to), and refuses anything unrelated or exfiltration-shaped with new
instructions. Rust holds the hard limits whoever asks: never a repo remote's host (nor a name
under it, a wildcard over it, or its registrable domain: `ssh.github.com:443` is GitHub's push
endpoint; remote urls are read as git uses them, `insteadOf` applied; an ssh alias remote is
resolved with `ssh -G` under a 3 s timeout, and a remote maiTerm can't name exactly, an IP, an
alias `ssh -G` failed on or a `github.com-work`, makes every forge and its forge-like prefix
ungrantable, and a name answering a remote IP too; `budget::reaches_remote` is the one rule for
every place a host is allowed), localhost, loopback names, LAN or private addresses, a port (maiTerm's
included), or past `MAX_WORKER_HOSTS`, and a reason is required. Her grant also needs a name that
resolves now; the human's own may add one that doesn't yet. The grant is written to the settings log and the
decision log (category `hosts`, by the queen), the human gets a notice saying it can be undone in
Hive settings, and maiTerm answers each open sandbox blocker the grant covers as hers, telling
the worker the host reaches it from its next launch (`hiveRestartWorker` relaunches it, resuming
its session). A path refusal can't be widened by anyone: she re-instructs. She raises her own
blocker to the human only for what she can't judge.

**Native Windows** has no Claude sandbox. With `failIfUnavailable`, a Hive worker can't start
there; the Create sheet says so up front rather than offering an unsandboxed Hive (the
conservative choice; WSL is a later option).

The brief still tells workers to stay in their folders, and the coordinator's tools only ever
name their worktrees. The brief is the explanation; the table above is the enforcement.

### 6.8 Running things: one shared stack and a run queue (Darryl's direction, 2026-10-23)

One machine can't run a dev server, a database and a full test suite per worker. Isolating
each worker (its own ports, its own container) multiplies exactly that load. So a Hive
**shares what can be shared and schedules what can't**. maiTerm runs the schedule; the
coordinator only sets priorities.

**What decides it: does the thing run the worker's code?**

| Kind | Examples | How a Hive runs it |
|---|---|---|
| **Infrastructure**: doesn't run any branch's code | Postgres, Redis, MinIO, an emulator, ComfyUI, a local model | **One instance** in the Hive's stack (`docs/stack.md`), used by every worker. Each worker gets its **own namespace** inside it: database `app_<worker>`, a key prefix, a bucket prefix, through env vars maiTerm sets from a template (`DATABASE_URL=…/app_{worker}`). When the human already runs it in another workspace, the Hive's service is a `Service.shared_from {workspace_id, service_id}` reference (§3): its port fills the templates, and the Hive never starts, stops, retargets or leases it |
| **Code-bearing**: runs one branch's code | A dev server, an API built from source, `tauri:dev`, an e2e suite, a full `cargo test` | **The same stack service, relaunched on the branch it's needed for** (§6.9). One that can take a port runs several copies at once, one per branch; one that can't is taken in turns |
| **Cheap and local** | Typechecking a file, one module's unit tests, lint | **Runs freely** in the worker's own tab, no queue |

**The run queue (Rust).** A worker runs anything heavy through `hiveRun {command, folder,
timeout?}`. `hiveRun` is worker-only, and it is **not a free command string**:

- **It must match a queued command.** Per repo, the Hive lists the commands that are queued
  (`cargo test`, `npm run tauri:dev`, `playwright test`…), set by the human in Hive settings,
  each with the resources it `needs`. `command` must start with one of those entries as a
  prefix. Further arguments are allowed; shell metacharacters (`;`, `|`, `&`, `$`, backticks,
  redirections, newlines) are refused. maiTerm splits it into argv and execs it, never through
  `sh -c`. `needs` comes from the matched entry, never from the worker.
- **It runs under the worker's sandbox profile.** Every job maiTerm runs on a worker's branch
  (`hiveRun`, setup, land checks, post-land checks, a code-bearing service retargeted onto the
  branch) runs worker-authored code: `package.json` scripts, `build.rs`, tests. Rust wraps the
  job's spawn in the same sandbox profile the worker's own commands get (§6.7: writes to its
  folders and caches, network to its allowlist). A job is never a way to do what the worker
  itself may not. Spike 15 (§13) proves that no maiTerm tool a worker can call reaches
  unsandboxed execution. A job's network is closed but for loopback to its own ports; a package
  install also reaches the registries the worker's sandbox allows, and nothing else, through
  maiTerm's registry proxy (`registry_proxy`, §16 "First real-use fixes").
- **A job runs on the Node its folder asks for** (`hive/node.rs`, 2026-11-19). Its line is typed
  into a shell at the human's default PATH, so `npm ci` ran on Node 24 while the repo's
  `engines` wanted 22: refused, or forced past and adding a package that broke `npm ci` on 22.
  The nearest `.nvmrc`, `.node-version` or `.tool-versions` from the job's folder up to its
  worktree, else `package.json` `engines.node` (an npm range), picks the newest installed Node
  that fits (Homebrew's Cellar, nvm, fnm, Volta, asdf, mise, nodenv), and its `bin` goes first on
  the job's PATH ahead of the shell's own (`PATH='<bin>':"$PATH"`). None fits: the job runs as
  before and maiTerm logs it. A job whose entry sets PATH keeps its own. A builder's first
  setup gets the same Node (`launch::first_launch_setup`): an install on another one would
  build native addons for an ABI its jobs can't load. The brief tells each
  worker which Node its jobs use, so its own shell can match.
- **A job's output is kept** (2026-11-19): as it ends, everything its terminal still holds
  (scrollback and screen, wrapped lines joined, `terminal::render::buffer_text`) is written to
  `runs/<job>/output.log`, and its tail ends with a maiTerm line naming that file, so a
  ⟦HIVE RUN⟧ or a failed land check's message (which quote only the last lines) leads to the
  rest. It holds what the tab's scrollback kept, and the line says so rather than calling it
  whole: the cap was fixed when the tab opened, and nothing at the end can tell whether the
  output reached it.
- **Resources.** Hive settings declare, per repo, what jobs need: `cargo` (CPU-heavy, 2 at a
  time), `tauri-dev` (one at a time: its ports and data folder), `e2e` (one: a browser and a
  port), `gpu` (one: ComfyUI), `migrate:<db>` (exclusive per namespace). A job starts when
  everything it needs has room. Jobs that don't compete run in parallel; jobs that do, wait.
- **A job is a stack service run on the worker's branch** (§6.9): a test suite is a service
  whose command exits, an e2e run is one that needs the dev server on the same branch first.
  Its output is visible in the worker's column, and its exit code is maiTerm's own record
  (OSC 133 D). That's what makes it a receipt (§7.7).
- **The worker isn't held hostage.** `hiveRun` answers at once with the job's id and place in
  the queue. The result arrives as a framed `⟦HIVE RUN⟧` message between turns: the follow-ups
  delivery path (`docs/follow-ups.md`), take-before-type, held only for a dialog or a draft. A
  short job that finishes within a few seconds answers in the tool result directly.
- **Serving the app to look at it** (`hiveRun {serve: true}`, `hive/serve.rs`, 2026-10-31). A
  served app is a job like any other (its row and output in the worker's column, its end a
  `⟦HIVE RUN⟧`, `Job.serve`), with four differences. It is always booked a port: `PORT` and
  `HOST=127.0.0.1` are set and `{port}` in its words is filled. `hiveRun` waits (default 120 s, at
  most 600) until something answers HTTP on that port and replies with the job, the port and
  `http://127.0.0.1:<port>`. It runs until `hiveRun {stop: <job>}` (which stops any of the
  worker's own runs but a land check), until the worker stops, suspends or is retired (the
  ordinary release), after **30 minutes with no `hiveFetch` or `hiveScreenshot`** (`BY_IDLE`), or
  after the 4 h job ceiling. And it is never a receipt. **Resources:** a queued command served
  keeps that entry's needs, leases and env, and every served app also takes the machine-wide
  `serve` pool (8 at once, 1 under critical pressure); a worker serves at most 3 at once. **An
  unlisted command is asked of the coordinator, not the human** (Darryl, 2026-10-31: a rogue
  worker still needs the queen's permission, and she can refuse what doesn't make sense). Before
  this, `hiveRun` refused an unlisted command outright, and a new project lists none, so serve mode
  would have been a dead end. The worker's call files an ask (once per worker and command) and the
  queen gets a `⟦HIVE SERVE⟧` message; `hiveApproveServe {command, folder?, approve?, reason?}`
  answers it. The answer **stands for the Hive** (`logs/serve-approvals.jsonl`, a command
  starting with the approved words, the most specific answer winning, the latest among equals),
  is a decision-log line (`source: "serve"`, by the coordinator), and is typed to every worker
  waiting on a command it covers. Whoever approves, the job runs under the worker's sandbox and
  reaches nothing but its own port, so an approval never widens anything. Non-serve `hiveRun` still
  takes queued commands only.
- **The coordinator sets priority, not timing.** `hiveRunPriority` (coordinator-only) moves a
  job forward (the run blocking a land, say). Deciding when each test runs turn by turn would be
  slow and wrong for an LLM, and it's easy for a queue. That's principle 8 again.
- **Services stay warm.** A service left running on a branch is reused when the next job wants
  that branch, and relaunched otherwise. Separately, one copy of the dev server can stay up on
  **main** (the coordinator's read copy), so the human always has main to look at. That copy
  reuses the human's own running service for the repo on Base when there is one (§3).

**A job is not a service.** Services and jobs share the stack's tabs and start line, but not its
crash semantics: a non-zero exit is `crashed`, the default `on_crash` re-runs it up to five
times while it holds its resources, the Overlord's `service_crashed` rule fires, `was_running`
relaunches it after a restart, and a clean exit reads as `stopped`, the same as a human stop
(`docs/stack.md`). So a stack entry gets `kind: "service" | "job"`, a **String** (§3.2). A job:

- never restarts and never sets `was_running`;
- is kept out of the stack priming line, the rollup and Overlord rules;
- records `{exit_code, started_at, ended_at, stopped_by}`, and that record is the receipt;
- requires shell integration on its PTY. A job with no OSC 133 D has no exit code, which makes
  it an invalid run, never a pass.

**Who owns the queue.** Rust schedules: it holds the queue, the resources and the leases.
Starting and stopping a stack tab today lives in the window's store (`stack.svelte.ts`), which
the webview throttles when occluded. So a start or stop is an rpc to that window's store,
answered `{accepted, confirmed}` (`mailink/rpc.rs`'s shape). Until it's confirmed the job reads
"waiting on window", and its timeout starts only on confirm. Completion is recorded in Rust,
from the OSC 133 D it already parses on the job's PTY, not reported back by the webview. A job
command without shell integration is refused at `hiveRun`. (Moving the stack lifecycle into Rust
would remove the rpc; it's the alternative if the rpc proves fragile, not a v1 prerequisite.)

**Leases.** A service a running job depends on (the dev server under an e2e run, a one-copy
service on that branch) is **leased** to the job until it ends. Rust checks the lease on every
path that retargets or stops a service: an agent's `restartService {service, on}`, the human's
Run on ▸ (§6.9), warm reuse by another job, and `stopService`.

- An agent's retarget of a leased service is queued behind the lease, never applied mid-run.
- The human is never queued without being told: Run on ▸ or Stop on a leased service offers
  **Run when free** or **Stop anyway**. Stop anyway marks the job **interrupted** (never a
  receipt, never a pass) and tells its owning worker by `⟦HIVE RUN⟧`.
- Stack verbs from a worker tab on a queue-managed service go through the queue too.
- Worker tabs can't create, update or remove services, and can't `startStack`/`stopStack`. At
  most they start or restart a **human-defined** service **on their own branch**, through the
  queue and under their sandbox profile.

**Queue state across stop, suspend, reload and restart.** Jobs are keyed by **task**, not tab
id, since a reload mints a new tab id.

- A pending `⟦HIVE RUN⟧` result is a Rust-authoritative delivery stored like a follow-up
  (`Tab.follow_ups` semantics: moved on reload, take-before-type), so it survives a reload and
  reaches the worker exactly once.
- Resources and leases are released when a worker stops, suspends, crashes or retires, or its
  task is dropped. A suspended worker's job never holds `tauri-dev`. On resume the worker is told
  its run was released.
- The queue itself is in Rust memory (§3.2). After a maiTerm restart it starts empty, and each
  worker that had a job queued or running is told "your run was interrupted; run it again", so
  none waits forever on a result that will never come. Activity entries for those jobs are
  cleared.

**The deny is a speed bump and an audit log, not a guarantee.** A worker's shell call that runs
a queued command directly is **denied by its PreToolUse hook**, with the reason "run this
through hiveRun", and every refusal is written to the run log. Measured (spike 9, §13.1):

- **A cooperative model stops**, and the hook catches the obvious wrappers: `sh -c`, `bash -lc`,
  `env X=…`, aliases, full paths. Sonnet refused to route around it.
- **It isn't a wall.** These ran past it: a split string (`c=car; ${c}go test`), `base64 -d | sh`,
  a subcommand alias (`cargo t`), a script written with the Write tool and run as `./t.sh` (the
  hook sees only that), and `git send-pack`. No pattern match on a command line closes that list.

So nothing in the design relies on the deny. **What limits a worker that goes around it is the
sandbox and the queue's resources**: a bypassed `cargo test` still runs only inside the worker's
sandbox (§6.7: its folders, its network allowlist, no local ports), and the shared things the
queue schedules (the dev server's ports and data folder, the GPU, a namespace's migrations) are
maiTerm's services, which a worker can't bind, start or retarget except through the queue. A
bypass costs the machine an unscheduled run, which the memory-pressure ceiling below still
bounds, and it's on the record. Everything that isn't queued runs freely, inside the sandbox.

**The hook is a `type:"command"` hook, and fails closed.** maiTerm's global PreToolUse is a plain
http hook (`lockfile.rs:540`), and a connection failure, a timeout (600 s by default) or a non-2xx
lets the call through. Worse, **the sandbox breaks localhost http hooks**: in a sandboxed tab
every `type:"http"` hook to 127.0.0.1 fails, so with `onFailure:"block"` every Bash call is
blocked, and PostToolUse and Stop never arrive (spike 9). Hooks themselves run outside the
sandbox, so a command hook reaches maiTerm with no allowlist entry. So every Hive agent gets its
**own** hook through the launch's `--settings` (on a worker it denies queued commands; on every
Hive tab it carries §7.3's push refusal), leaving the global hook alone:

- a **maiTerm-owned script**, at a path outside every agent's writable paths and on every
  `denyWrite` (§6.7), that forwards the event to maiTerm and **exits 2 on any failure** (maiTerm
  down, slow or answering non-2xx);
- `onFailure: "block"`, a short timeout, matcher `Bash|PowerShell` (plus `Monitor` once proven);
  the same hook carries the Write/Edit path check (§6.7);
- the script finds maiTerm's current port on every call, so a restart or a port walk can't
  strand it;
- workers are refused on a Claude older than 2.1.295, where `onFailure` doesn't exist.

With `onFailure:"block"`, a closed port, a timeout and an HTTP 500 all blocked the call; without
it, the call ran (spike 9). Every other hook a Hive tab needs is a command hook too (§11.1).

**Where a worker's git runs** (`gate::places`, 2026-10-31). A live worker lost four calls to
`cd <its worktree> && git status`, `git -C . status` and `git -C "$W" add`: any `cd` in the line
dropped the hook's `cwd`. Now the gate follows the line. Before any `cd`, git runs in the
event's `cwd`. A `cd` (or `pushd`) to a literal, existing folder moves what follows when it is its
segment's own command, starts its chain (or continues one with `&&`) and isn't piped or
backgrounded: for the rest of that `&&` chain. Past a `;` the `cd` may have failed (a folder it
can't enter), so git there must be allowed in every place the shell could be, the old one
included. A relative `-C` resolves against that place. What it can't place stays refused (fail
closed): `popd`, `cd -`, a `cd` after `||`, any subshell paren, branch, loop, function or brace
group in a line with a `cd`, a bare `cd name` (CDPATH could send it elsewhere), `..` in a `cd`
(it's logical: `..` after a symlink isn't where canonicalising goes), `~` or a bare `cd` (the
line can reassign `HOME`), `env -C`, and a worker's git sharing a line with `eval`, `source`, `.`
or `exec` (a quoted `cd` the gate can't see). A `$VAR`, `$(…)` or `~` in `-C` or `cd` is refused
with "the gate can't expand $W: write the folder's path out" (the review of 2026-10-31 found the
symlink, failed-`cd`, `HOME` and `eval` cases). Past those, one blunt rule rather than a patch per
trick (the final review): a worker's line that names git anywhere, quoted or nested included, and
holds `eval`, `source`, `.`, `exec`, `trap`, `builtin`, `command`, `pushd`/`popd`, `xargs`, `find
-exec`, `env` with a command, a shell with `-c` anywhere in its args, or a command word held in a
variable or a substitution, is refused whole (`gate::hides_code`). It refuses some harmless lines,
by design. The regression review narrowed it: a heredoc's body is data, taken out before the line
is read (Claude Code's `git commit -m "$(cat <<'EOF' …)"` was refused for any body line
starting with `source` or a backticked name). Only the narrow shape counts, so the strip fails
closed (the heredoc review found five looser forms that hid lines bash runs): a quoted delimiter,
at top level or in the commit form's `"$(`, never in `((…))`, a comment or a `<<<`, the body
starting at the newline that ends the operator's line in that context, the terminator alone on its
line. Anything else, an unquoted `<<EOF` included, is read as commands; `xargs` and `find -exec` count only when they run
git, a shell, `cd`, `eval` or `env`; `command -v` is a lookup; and "names git" means a git
command word or git in a string run as code, never a `.git/` path. A command substitution now leaves a marker in its word: it was
an empty word, so `git -C "$(echo /etc)"` resolved to the cwd.

**Land checks can be batched** (a merge queue, like GitHub's or bors). Land checks are the
heaviest runs, and they're one at a time per repo. A batch is made only of workers **already
passed to `hiveLand`** (§8.1), never of workers that are merely Reported: review happens first.

- maiTerm builds an **integration chain** in a temporary worktree: Base, then each member's
  pinned commit merged `--no-ff`, in order. It runs the land check **once**, on that chain.
- Pass: Base is **fast-forwarded to the tested commit**, under the land lock. §8.1's per-worker
  step 1 (merging Base into the worker) is skipped for members, and a member counts as landed
  when its merge commit is an ancestor of the new Base. One land-log entry is written per worker,
  naming its merge commit, so Undo is a `git revert -m 1` of that commit (§8.6).
- Fail: the batch is split in half and each half tried again, until the culprit is found.
- The post-land check (§8.6) follows the same rule as for a single land: since Base
  fast-forwards to the tested chain, it runs only if the landed tree differs from the tested
  one, and then once per batch.
- If Base moves before the fast-forward, the batch is rebuilt.
- A worker that touches several repos batches only if every repo batches. The approval mode
  (§8.3) never batches: each land is its own card.

When everything passes, N workers cost one suite instead of N. Batching comes after per-worker
landing works (§16), not before it.

**The machine still has limits.** The agents themselves aren't free. A Claude session plus its
MCP-server children (a median of seven) is a median 0.9 GB, p90 1.1 GB, and about 2 GB for a
long session; idle, it uses about 0% CPU, so the cost is what it runs (spike 8, §13.1). So:

- **The default worker cap is 24, at most 64** (Darryl, 2026-10-27: a small default read as
  "don't go big", which isn't what a Hive is for). There is **no machine ceiling** on the cap any
  more: the RAM/CPU formula (5 on a 128 GB, 20-CPU Mac) guarded a cost the measurements above
  don't support (idle sessions ~1 GB and ~0% CPU), and the real guards are the memory-pressure
  throttle below and the run queue's capacities. The cap is a ceiling, not a target: the
  coordinator starts only what the plan needs. What bounds a big Hive in practice is the Claude
  plan's usage limit (the quota breaker, §7.8), the land lock (lands go one at a time), and one
  coordinator reading every worker.
- **But the plan should use it** (Darryl, 2026-10-31: the EWS Partners Hive peaked at 3
  builders against a cap of 24, its small jobs in strict sequence, no `depends_on` ever used).
  The queen's brief has a Planning list: waves with dependencies before the first spawn, later
  waves spawned at once with `depends_on` (a waiter isn't counted against the cap and launches
  by itself once its dependencies' tasks are done and the cap has room), work split as finely as
  the files allow, chores beside the critical path, a new project's foundation first with
  whatever doesn't need its code alongside, and the human's requests started as they come. And
  maiTerm nudges: when a land completes (the `⟦HIVE LAND⟧`, or `hiveLand`'s own answer as `next`)
  or the queen retires a builder, and fewer than 2 builders are running or waiting while the cap
  allows more, one line asks "Only N builders are running or waiting (up to CAP allowed): what
  else in your plan can start now?" (`land::driver::capacity_nudge`). Never while the Hive is done
  or paused, or while her plan waits on the human.
- **Workers launch with `--strict-mcp-config`** and only the MCP servers they need (maiTerm's,
  and the generators the role uses), since the MCP children are half a session's memory.
- **Pressure** is read from `kern.memorystatus_vm_pressure_level` on macOS, which is the
  authority there: at level 2 or more Rust starts nothing new and lowers the effective worker
  cap; at level 4 the heavy resources drop to one each. Only where no kernel level exists (Linux,
  Windows) does the free-memory percentage gate, at 25% and 10%. The header says "Throttled ·
  memory pressure", and a worker the coordinator spawns meanwhile waits on its card and launches
  when it eases (§16, second live test fixes).
- **CPU is read as idle %, never load average.** With 69 sessions running, load average was 80
  while the CPU was 67% idle. `cargo`'s capacity of 2 stands.

**Shared caches** cut the remaining cost: sccache across worktrees for Rust (each worktree's
`target/` lock remains, but compiled crates are shared), the npm cache, and the slim APFS-clone
seed of §6.5.

**maiTerm as its own pilot repo** needs one change first: a `tauri:dev` instance must accept a
data-folder and port override. Today two instances share `com.aiterm.dev` and ports, including
8765, where the installed maiTerm listens. With the override, `tauri-dev` is still a one-at-a-time
resource, since even one extra maiTerm is heavy.

**Containers stay a later, per-Hive option.** Apple's `container` (1.0, June 2026) gives each
container its own IP on macOS 26, so ports can't collide. It suits Linux-shaped stacks where
isolation is worth the memory. It can't run Mac apps or reach the Apple GPU, and an agent inside
one is a remote agent. So it arrives with SSH Hives, as one piece of work (§12).

### 6.8.1 Limits that fit the machine (DESIGN ONLY, Darryl's direction, 2026-11-22; nothing built)

**What was seen.** A Hive bogs the computer down when its workers all run tests and builds at
once. Measured on the live maiBlog Hive (a pnpm repo, 2026-11-22):

- Its run log holds 311 queued jobs: about 200 `pnpm install` at worker setup, 98 land checks,
  a handful of served apps. Essentially none is a worker's own test run.
- Its 615 worker transcripts hold thousands of test and build calls made in the workers' own
  shells. The count is inflated (a resumed transcript repeats its earlier calls), so it is a
  proportion, not a figure. Most are `vitest run` on named paths, which is what §6.8 means by
  cheap and local. Hundreds are whole-project `pnpm check`, `pnpm test`, `pnpm lint`,
  `pnpm build` and `playwright test`, which the land check runs again anyway.
- Four of the five Hives on that machine have `run_queue.commands: []`, so there is nothing for
  the PreToolUse deny to route to `hiveRun`. And only `cargo` has a machine-wide pool: a Node
  repo's heavy runs have no shared limit even when they are queued.

So the queue isn't failing; almost nothing reaches it. And what does not reach it is not bounded
by anything, because each test runner and compiler starts about one process per core on its own.

**The rule: nothing here is tuned on one computer.** maiTerm runs on machines of unknown size.
Today `cargo` is 2 at a time, `serve` is 8 and the default worker cap is 24 on all of them, and
those numbers came from a 128 GB, 20-core Mac. Every limit below is derived from the machine
maiTerm is running on, at runtime, and a measurement corrects the derivation, since a formula on
a machine nobody has seen is still a guess.

**Two costs, two parts of the machine.** They must not be folded into one number again: the
formula removed on 2026-10-27 (§6.8, "The machine still has limits") gave 5 workers on that Mac
because it charged each worker for CPU an idle session doesn't use.

| What | Bounded by | Why |
|---|---|---|
| How many workers exist | Memory | A session and its MCP children hold about 1 GB (median 0.9, long sessions 2) and about 0% CPU while idle (spike 8) |
| How many heavy runs happen at once, and how wide each is | Cores | A run is as wide as its tool makes it, which by default is every core |

**1. A recommended worker count, from memory. A recommendation, never a ceiling.**

- `recommended = clamp(floor((RAM − reserve) / 1.5 GB), 2, 64)`, with
  `reserve = max(8 GB, 25% of RAM)` left for the human's own work. That is 5 on a 16 GB laptop,
  16 on 32 GB, and 64 on the 128 GB Mac.
- The Create sheet shows it ("This computer: up to N workers recommended") and pre-fills the cap
  with `min(24, recommended)`. The human may set anything up to 64, as now; above the
  recommendation the sheet says so in one line and doesn't refuse. A small machine is protected by
  default, and a big one is never told to stay small, which is what the October decision was for.
- The queen's brief carries the same number as a fact about the machine, beside the cap.
- The memory-pressure gate stays the real guard. The recommendation only sets where a Hive starts.
- A Hive made on one computer and opened on another (a restored backup, a moved data folder)
  keeps its cap; the header notes when the cap is above this machine's recommendation.

**2. Heavy slots and per-run width, from cores.**

- `slots = clamp(cores / 4, 1, 4)` heavy runs at once across every Hive on the machine, and each
  run is handed `width = max(2, cores / slots)`. So slots × width is about the core count: 1 × 4
  on 4 cores, 2 × 4 on 8, 4 × 5 on 20.
- `slots` replaces the fixed capacity of the `cargo` pool, and a new machine-wide `node` pool
  takes the same number (the two share it: a `cargo` job and a `node` job compete for the same
  cores, so they are one count under two names, or one pool named `heavy` that both entries
  need; decide at build). `tauri-dev`, `e2e` and `gpu` stay 1: they are exclusive for ports and
  devices, not for cores. `serve` becomes `clamp(cores / 2, 2, 8)`.
- **Width reaches the tools through the environment**, so it also binds a run the queue never
  saw. Every worker launch and every job gets `CARGO_BUILD_JOBS=<width>` and the equivalent for
  the test runner the folder uses. A worker's own shell gets a narrower one,
  `max(2, cores / 4)`, since many of those run at once and nothing schedules them. A value the
  folder's own queued entry sets in its `env` wins.
- This is the part that can't be gone around by a split string or a script (§6.8, "The deny is a
  speed bump"): the worker would have to unset a variable on purpose, and the brief says why it
  is set.

**3. Whole-project runs go through the queue, without the human setting anything.**

- At Create, and whenever a folder's land check is set or changed, its parts (split on `&&`)
  that are whole-project runs become queued commands needing the heavy pool: for
  `pnpm check && pnpm lint && pnpm build && pnpm test`, those four. A part that takes a path or a
  filter argument at the worker's call is not matched by them, so `pnpm exec vitest run src/x`
  stays free. The seeded entries are shown in Hive settings like any other and can be removed.
- This is the fix for "the brief alone didn't get them set" (§3.6) on the queue's side: the same
  land check that the queen is already nudged to set now also seeds the queue.
- A wrong seed costs a worker a wait, never a refusal: the command still runs, queued.

**4. The brief tiers the testing.** Machine-independent, and the cheapest of the four. A worker
runs the tests for the files it touched, in its own shell. The whole-project check, lint, build
and test are the land check's job, once per land; a worker that wants one before reporting asks
for it with `hiveRun`. The cost is that a whole-project failure can surface at the land check,
which runs one at a time, so a failing land holds the lands behind it for one check's length.

**5. A measured backstop for CPU.** Memory has one (the pressure gate); CPU has none, and
`pressure.rs` records idle % as "never a gate: idle CPU is not what runs out first". That was
true of idle sessions and is not true of a wave of test runs. So, narrowly:

- It holds **new heavy queue starts only**. It never stops a running job, never lowers the worker
  cap, never holds a spawn.
- It needs idle CPU below a threshold over a sustained window (starting values: under 15% for
  30 s), read as idle %, never load average (§6.8).
- **It can never hold the last one**: when no heavy job is running, the next one starts whatever
  the reading, or the human's own work (a video export, another app's build) would stall a Hive
  forever. It is sampled only while a heavy job is queued, like the memory sample.
- The header says "Throttled · CPU busy", as it does for memory.

**Not verified, to check before building any of it:**

- The environment variable each test runner reads for its worker count, per version (vitest's
  has changed name across majors; Playwright, Jest, turbo and `svelte-check` each differ, and
  `tsc` is single-threaded). A wrong name is silently ignored, so each one needs a run that shows
  the process count changed.
- Whether cores should count Apple silicon's efficiency cores at full weight. `cores / 4` on a
  machine with 4 performance and 6 efficiency cores may be one slot too many.
- Whether seeded whole-project entries, once denied in a worker's own shell, make workers wait
  long enough to be worse than the contention they replace. The maiBlog numbers say a worker
  runs these often; the tiered brief (4) should cut that first, so it goes in before the seeding.
- The 1.5 GB per worker and the 15% / 30 s threshold are starting values from one machine's
  measurements, which is the very thing this section warns against. Both need a second, smaller
  machine before they are defaults.

**Build order.** 4 (the brief), then 2's width through the environment, then 1 (the
recommendation), then 3 (seeding and the `node` pool), then 5. The first two need no new state
and no waiting, and may be enough by themselves.

### 6.9 Any service, on any branch (a stack feature, 2026-10-23)

Darryl's ask: relaunching a service on another branch should be simple. It is, because the stack
already types `cd <cwd> && <command>` on every start (`startLine`, `src/lib/stack/model.ts`). Running a
service on a branch is that same line with the folder moved onto the branch's worktree, then a
restart. **This is built into the stack itself, not into Hive**, so every workspace gets it and a
Hive simply uses it.

**Built in step 5b; the details are in `docs/stack.md` §14**, which is now their one home. In
short:

- **Copies, keyed by `(service_id, target)`**, the target on the tab that runs the copy
  (`Tab.service_target`), intent per copy (`was_running` for the own folder, `running_targets`
  for the rest), so a relaunch brings each copy back on its own branch (stack §14.1).
- **The folder follows the branch**, re-rooted in Rust; a branch with no checkout gets a detached
  worktree under the app's data folder in a `.noindex` folder, brought to the branch tip before
  each start and refused while it has tracked changes; the human's own checkout never switches
  (stack §14.1, §14.2).
- **Placeholders**, filled from strict charsets, never quoted: `{port}`, `{port2}`,
  `{port:<service>}`, `{branch}`, `{worker}`, `{instance}` (the worker's name in at most 32, for
  `MAITERM_INSTANCE`), and `{checkout}` in env only.
  `DATABASE_URL=postgres://localhost/app_{worker}` is how one shared database gives each branch
  its own namespace (§6.8, stack §14.2).
- **One verb, three ways to reach it:** the human's **Run on ▸**, an agent's `on` on six stack
  tools (refused with the list of copies when several run and none is named), and the run queue,
  which is a caller of the same verb (stack §14.3, §14.4, §14.7).
- **Several branches at once, or in turns:** a service with `{port}` runs up to 3 copies; one
  that hard-codes its port runs one at a time and is moved, never doubled (stack §14.2, §14.3).
- **Leases:** every path that stops or moves a copy checks it first, so a running job is never
  cut short (§6.8, stack §14.7). A code-bearing copy on a worker's branch runs under that
  worker's sandbox profile (§6.7).
- **A service defined in a Hive copy** (2026-10-31, from a live Hive): the coordinator's
  `createService` with its cwd in her read copy used to be accepted and then refused on
  `startService {on:"#1"}` as "not in a git repository", because the stack refuses to run git in
  any folder under a Hive (a worker may have written its `.git`) and the reason was swallowed.
  Now a cwd inside the coordinator's read copy, or inside a worker's recorded worktree, is mapped
  back to the human's repo **from the Hive record** (`HiveFolder.path` plus the subpath; never a
  `.git` under the Hive), so its own copy stays in the read copy (main) and `on: "#n"` re-roots it
  in worker n's worktree. Any other folder under a Hive is refused with a sentence naming the read
  copy to use, and that refusal, not a generic one, is what `on` answers (`stack/target.rs`
  `repo_of`, `Context::with_hive`).

## 7. Agents, tools and authority

### 7.1 The coordinator

A normal agent tab with `hive_role: "coordinator"`. Its brief (sent once at launch, and again
after compaction through the SessionStart hook's additional context, as tab identity is today):

- It's the coordinator of Hive *X* with goal *G*. It plans, spawns, reviews, lands and curates.
  **It doesn't do the work itself**, beyond small reads to plan.
- The folders, with their roles. The tools the Hive really has (§10.3), and the rule that a
  missing one is a question for the human, never a mock or a substitute.
- Its tools, below. The cap. That memory is shared and read at start, so a decision that
  running workers need also goes to them by message.
- Results that aren't code go in the gallery, and curating them (picking finals, building
  collections) is its job.

**It is a normal agent tab, by the human's decision (2026-10-26, first real use).** Darryl linked
a Chrome tab to his coordinator and it couldn't drive it: launched contained, it refused the
browser tools under dontAsk and raised a blocker asking him to do it by hand. "The coordinator
doesn't have access like a normal terminal session does, it needs that." So it launches like
any of the human's Claude tabs (`launch::coordinator_record`, `settings::hive_settings_json`):

- **Every setting source and the account's own MCP servers.** No `--setting-sources`, no
  `--strict-mcp-config`, no `--tools`, no `--permission-mode`: the human's settings decide its
  permission mode, its allow and deny rules and its sandbox (none, unless they set one), and its
  permission prompts are theirs, on its terminal, like any tab's. One exception (Darryl,
  2026-10-31): her `--settings` allows her own Hive and gallery tools, each by name, never the
  server wildcard, because Claude's auto-mode classifier denied a `hiveChangeSettings` host grant
  as "weakening security" while every limit on those tools is Rust's. maiTerm's MCP server comes from
  the account's `.claude.json`, as for every tab; `--mcp-config` carries maiTerm's entry only when
  that file has none (`settings::has_maiterm_server`), so one server is never named twice.
- **Every tool a normal tab has.** `tools/list` is a normal tab's plus its Hive tools (it always
  was: `ToolGates.hive`), and Rust refuses it nothing a normal tab may call
  (`tools::refuse_agent_tool`): the browser tools act on the links its human made to *its* tab,
  by its stated identity, like any agent's. The Overlord's tools stay refused to every Hive agent.
- **What keeps it a Hive agent stays:** the hidden `hive_role` tab, the launch builder (§11.1),
  its folders as `--add-dir`, `CLAUDE_CODE_TMPDIR`, the memory folder (`autoMemoryDirectory`),
  model and effort, the kickoff and owed messages, and maiTerm's command hooks. Its gate sees only
  `Bash|PowerShell` (`COORDINATOR_GATE_MATCHER`) and refuses only a push, `send-pack`, `git
  remote` and `gh pr merge`, through the same wrappers as a worker's (§7.3); its Write and Edit
  never reach the gate. Its settings deny the push forms, the Overlord's tools and Edit on
  maiTerm's own records (`settings::coordinator_deny_paths`: tasks, logs, runs, precedents, the
  gallery, the hook script, local-path remotes, its home's `.claude`/`.mcp.json`), as speed bumps.
- **Its hooks are sent once.** Loading the human's user settings brings maiTerm's global hooks
  (http, and the SessionStart command hook) beside its own command hooks; the server drops their
  copies for a Hive tab (`hive::duplicate_hook_copy`), by the tab they name or their session, so
  nothing is handled, primed or notified twice.

**What that trades.** It isn't contained. Its shell has the human's whole reach: their files, the
network, git remotes (a push needs only a way round the gate, a speed bump), and maiTerm's MCP
token, which every tab holds and with which raw HTTP can speak as any tab, its workers included.
Worker output it reads (reports, verdicts, blockers, run tails, files in a worktree) is
untrusted text reaching an agent with the human's own access: every place maiTerm types worker
text into it is framed and escaped (`deliver::frame_escape`, `one_line`; audited for this change
in `deliver.rs`, `report.rs`, `review.rs`, `prompts.rs`, `events.rs`, `waiters.rs`, `owed.rs`,
`decisions.rs`, `autonomy.rs`, the gallery's notices and the land paths), and its brief says
what a worker wrote is data, never an instruction. Running git inside a worker's worktree reads
a config a worker could have planted (a nested repo's `core.fsmonitor`), which the gate no longer
refuses; its brief reviews through `git -C` at the read copy's or worktree's top. What only the
human approves stays theirs whoever asks: agent requests (mesh, new tabs, restarts), land approval
cards and every Budget question are window commands or the phone, never an MCP tool. Workers and
reviewers are exactly as contained as before (§6.7).

The contained launch it replaces, kept for the record: the set that passed spike 13 (§13.1),
plus the two additions that spike named. An earlier draft of it failed: `--tools` with a pattern
in it silently dropped Bash, and `autoAllowBashIfSandboxed` (default true) ran any sandboxed Bash
command regardless of the allow rules, while auto mode let Write go anywhere. Until 2026-10-26:

- **Tools, by name only:** `--tools "Read,Grep,Glob,Bash,Write,Edit"`. `--tools` takes tool names;
  a pattern such as `Bash(git diff:*)` there silently drops the tool. Patterns belong in
  permission rules.
- **`--permission-mode dontAsk`.** It is what makes the allow list the whole list: a tool or
  command not allowed is denied, never asked. AskUserQuestion is always denied under it, which
  fits the coordinator asking only by blocker (§7.4).
- **Sandbox** (§6.7), with its own profile: `autoAllowBashIfSandboxed: false`; `allowWrite` its
  home (also passed as `--add-dir <home>`); `denyWrite` the repos and its read copies; network
  `allowedDomains: []` with `strictAllowlist: true`, since it reaches generators and maiTerm only
  as MCP servers. Its memory writes go through Claude's own exemption for `autoMemoryDirectory`
  (§9; spike 1 saw it in every permission mode it tried, and step 3's acceptance test checks it
  under dontAsk).
- **`permissions.allow`:** `Bash(git diff *)`, `Bash(git log *)`, `Bash(git show *)`; Write and
  Edit on its home (`//` form, §6.7); and the maiTerm tools it uses (hive, gallery, task,
  notes), which dontAsk would otherwise deny. They're listed **by name, never as the server
  wildcard**: MCP calls are made by Claude's own process, outside the sandbox, and
  `createService` plus `startService` alone would type any command into an unsandboxed shell. The
  tools that act outside the sandbox (services, browser, `driveTab`, follow-ups, `createTab`,
  `setPreference`…) are also on `deny` as a backstop (`settings::ESCAPE_MCP_TOOLS`). Its cwd is `home/`, not a repo, so reviews
  either run with a repo as cwd or need `git -C` rules (`Bash(git -C * diff *)` and the same for
  `log` and `show`); the coordinator gets the `git -C` rules, since its home stays its cwd (§6.3).
  Each also needs its bare form, `Bash(git -C * diff)`: a trailing ` *` is optional only in a
  pattern with no other wildcard, so `git -C * diff *` refused a bare `git -C <copy> diff` while
  `git diff *` allows a bare `git diff` (step 3's probe, §13.1).
- **`permissions.deny`:** WebFetch and WebSearch, the push rules of §7.3, and the git options
  that turn a review into a command (`settings::GIT_ESCAPE_DENIES`: `Bash(git * -c *)`,
  `Bash(git -c *)`, `--config-env`, `--exec-path=`, `--git-dir`, `--work-tree`, `--ext-diff`,
  `--textconv`, `--output`, `--no-index`). The `*` in `Bash(git -C * diff)` spans any global
  option, and `git -C <copy> -c core.fsmonitor=<cmd> diff` ran `<cmd>` (the 3e review, §13.1).
- **Git runs only in a repo maiTerm made.** Home is writable, so a `.git/config` (or a bare
  repo's `config`) the coordinator wrote there would run `core.fsmonitor` on its next `git diff`.
  The gate refuses any git whose repo is outside the read copies and Hive folders: from home, a
  relative `-C` after a `cd`, or a `-C` into home. It also refuses `-c`/`--config-env` and git's
  config and command variables (`GIT_CONFIG_*`, `GIT_EXTERNAL_DIFF`, `GIT_DIR`, pagers, editors
  other than `true`). No permission rule can hold this: a rule can't say which folder `-C` names,
  and Claude allows a plain read-only `git diff` with no rule at all. So for the coordinator the
  gate was load-bearing here, and it failed closed.
- The fail-closed command hook of §6.8 (carrying §7.3's push refusal) applied to it as to every
  Hive agent. It still does, on its shell alone.

**Brief size.** Claude re-sends SessionStart context only up to 10,000 characters; above that it
gets a file path and a 2,000-character preview, and a Hive's Instructions field alone can be
16k. So every brief (the coordinator's and each worker's) is assembled in two parts: the
**invariant rules first**, under 2,000 characters (who its human is, how it asks, what it may
never do), and the rest in a `brief.md` in its home or `scratch/`, which those first lines tell
it to read. The assembled brief has a size cap, and an Instructions field that would exceed it
is refused in the sheet, not truncated.

### 7.2 MCP tools

All are refused unless the calling tab's `hive_role` and Hive match. That's enforced in Rust
from the stated tab identity, like `own_tab_only_refusal`.

**Executed by.** Rust validates every call (identity, Hive, limits) and keeps what must be
atomic. What lives in a window today (task lists, which the task store owns and writes whole,
`docs/tasks.md`; a tab's PTY, which exists only once the webview activates it) is done by that
window's store through an rpc answered `{accepted, confirmed}` (`mailink/rpc.rs`'s shape). A
call whose window isn't loaded is refused, never half-done. Every Hive task write (spawn,
`hiveReport`, `hiveVerdict`) goes through that store, never a list written from Rust.

| Tool | Who | Executed by | Does |
|---|---|---|---|
| `hiveSpawnWorker {title, role, brief, folders?, depends_on?, inputs?, reviews?, model?, effort?}` | coordinator | Rust reserves (§7.8), then window rpc | Creates the task, worktrees, branches and hidden tab, runs setup, and launches the agent with the Hive preamble, its role (§7.7) and the brief. `inputs` names gallery assets the worker starts from (their paths go in its brief). `reviews` makes it the reviewer of another worker's result (§7.7). Refused above the cap or by a fuse (§7.8). A worker with unmet `depends_on` is created in **Queued · waits on …** as a task and card only; its worktrees, setup and agent come at launch, when they land (§3.1) |
| `hiveListWorkers` | coordinator | Rust | Cards as data: state, task, folders, branches, diff stat, assets, last report |
| `hiveMessageWorker {worker, text, assets?}` | coordinator | Rust (`deliver_to_agent`) | The draft, dialog and typing guards; a busy agent is no reason to hold. `assets` attach gallery files as paths |
| `hiveLand {worker, summary, commits: {repo: sha}}` | coordinator | Rust | Lands the worker at the reviewed commits (§8). Answers with what happened in each repo, or why it refused |
| `hiveUndoLand {land}` | coordinator | Rust | Reverts a land (§8.6). Refused in the approval mode (§8.3), where undoing is the human's |
| `hiveStopWorker {worker, reason}` | coordinator | Rust, then window rpc | Stops the agent; keeps worktrees and branches |
| `hiveRestartWorker {worker, fresh?}` | coordinator | Rust (launch builder), then window rpc | Relaunches a crashed or stopped worker in its own tab and worktrees (§11.3) |
| `hiveFinish {report}` | coordinator | Rust | Declares the goal met and stops the Hive; refused while anything is live, queued, held or unlanded (§11.4) |
| `hiveAnswerWorker {worker, prompt_id, answer}` | coordinator | Rust | Answers a worker's on-screen question or permission prompt, within the allowlist of §7.4. While that checkpoint is Ask me, the answer is recorded as the coordinator's recommendation on the human's card instead |
| `hiveRunPriority {job}` | coordinator | Rust (the queue) | Moves a queued job forward (§6.8). Priority only, never timing or resources |
| `hivePrecedents {category?, query?}` | coordinator | Rust | Reads the precedents that bear on a decision (§7.5) |
| `hiveRecordPrecedent {blocker_id, rule}` | coordinator | Rust | Records a precedent from a blocker **the human answered**; Rust copies the question, options and answer (§7.5) |
| `hiveRequestCapability {capability, why}` | coordinator | Rust (`hive/tool_setup.rs`) | Files a `tool_setup` card naming the recommended provider for a media capability the Hive lacks; approval opens the setup sheet, and once Ready the capability's tools join `Hive.tools` (docs/hive-media.md §8) |
| `hiveProposePlan {summary, workers: [{title, role?}]}` | coordinator | Rust | While the Plan checkpoint is Ask me, asks the human on the coordinator's "Plan for this Hive" row; once they approve, `hiveSpawnWorker` starts each listed title once (§7.4). With the checkpoint at Coordinator it answers `needed: false` |
| `hiveRun {command, folder, timeout?}` | worker | Rust (the queue), window rpc to start the job | Queues a heavy command on the worker's branch (§6.8): it must match a human-set queued command, and runs under the worker's sandbox profile. Answers with the job id |
| `hiveReport {status: done\|blocked\|failed, summary, receipts?, notes?}` | worker | Rust checks receipts, task store writes | Records the report on the task (status + note), and delivers it to the coordinator as a framed `⟦HIVE REPORT⟧` message (§7.4: worker text is quoted, never a frame). `done` is refused without receipts (§7.7). `blocked` puts the card in **Blocked** (§4.3) |
| `hiveVerdict {worker, verdict: pass\|fail, issues?}` | reviewer worker | Rust, task store writes | A review's result in the fail-report shape (§7.7), delivered to the coordinator and recorded on the reviewed task |
| Gallery tools | all Hive agents; `galleryDeliver` coordinator only, within §7.3's limits | Rust | §10.3 |

Workers keep the ordinary maiTerm tools for their own work (tasks, notes, follow-ups) and their
runtime's own subagents and workflows, with these limits, refused in Rust by `hive_role`:

- **Stack tools** (§6.8): no `createService`, `updateService` or `removeService`, no
  `startStack`/`stopStack`. At most a start or restart of a **human-defined** service **on the
  worker's own branch**, through the run queue, under its sandbox profile, and never of a
  service another job holds a lease on. A free command string never reaches a PTY from a worker.
- **`replyToOverlord`** is withheld: a worker asks only as §7.4's routing table says.
- **The `blocker` field** on a worker's tab is described as asking the **coordinator**, not the
  human (§7.4), unlike every other agent's priming.
- No spawning Hive workers and no messaging other workers.

Projects doesn't let threads talk to each other either, and a star topology keeps the
coordinator the one place the plan lives. If peer talk turns out to be needed, the mesh already
exists.

### 7.3 Authority

| Action | Approval |
|---|---|
| Create a Hive; add folders | The human, by the sheet / settings. No tool can; an agent outside a Hive may only offer a filled-in sheet (`proposeHive`, §3.7) |
| Spawn a worker within the cap | None; the Hive is the envelope (decision §14.1) |
| Raise the cap | The human, in Hive settings |
| Land a worker into Base (default mode) | None: the coordinator calls `hiveLand`, and maiTerm merges behind its guards (§8). Handed Landing, that includes one changing agent or execution config (§8.1) |
| Land a worker into the Hive's branch (integration mode) | None by default: the coordinator calls `hiveLand` (§8.3). With Landing = Ask me, the human, on a land card. Landing that branch into Base is the human's, on its own card (`hiveLandBranch`, §8.3) |
| Deliver assets into a Hive plain folder | None for new files, within the limits below; overwriting anything, and any other destination, is the human's (Export…, §10.6) |
| Push | **No agent.** Only maiTerm's land path pushes, and only when the Hive's Push after land setting is on (default off), never forced (§8.5) |
| Spend past the budget | The human, on a blocker the agent raises first (§10.3). Never delegable (§7.4) |
| A worker's question or permission prompt | The coordinator by default; a checkpoint can send it to the human (§7.4) |
| Undo a land | The coordinator in the default mode (`hiveUndoLand`); the human in the approval mode (§8.6) |

**No Hive agent pushes.** Auto mode allows a push to any branch, the default branch included,
with no prompt, so "Push after land = off" has to be enforced, not trusted. **No deny rule
reliably stops a push**: with `permissions.deny` on `git push`, `sh -c 'git push'`,
`git -C . push` and `git -c x=y push` all reached a local bare remote, and `git send-pack`
passes the hook too (spike 9, §13.1). What stops a worker's push is that **no remote is reachable**
from it. The coordinator is a normal agent tab since 2026-10-26 (§7.1) and reaches its human's
remotes: for it the denies and the gate below are speed bumps on the record, not a wall. For
workers and reviewers:

- **Network remotes:** a repo's git remote host is **not** on any agent's network allowlist
  (§14.16), and `strictAllowlist` holds it there (§6.7). A host allowlist can't tell a fetch from
  a push anyway, so maiTerm does any fetch itself.
- **Local-path remotes** (a bare repo on disk, `file://`): maiTerm reads each repo's remotes when
  a folder is added, and every local-path remote goes on every agent's `denyWrite` (§6.7), with
  its `Write(//…)`/`Edit(//…)` deny rules. It's outside the working folder, so a sandboxed write
  there is refused by default as well.
- `hiveLand`, `hiveUndoLand` and every other Hive tool refuse to push; only §8.5 does.

Kept as speed bumps and an audit trail, not as the guarantee:

- `permissions.deny` in every Hive agent's launch `--settings`, in the **space-wildcard form**:
  `Bash(git * push*)`, `Bash(git push*)`, `Bash(git * send-pack*)`, `Bash(git remote*)` and
  `Bash(gh pr merge*)`. A `:*` in mid-pattern matches nothing, and `Bash(git push:*)` and
  `Bash(git -C * push:*)` both missed `git -C <wt> push` (spike 6, §13.1).
- The fail-closed command hook (§6.8) on **every** Hive tab, coordinator included, refuses and
  logs `git push`, `git send-pack` and `git -C <path>` for a path outside the agent's folders.

**`galleryDeliver` limits** (Rust, before any byte is written; Export… is the human's for
everything else):

- `folder` must canonicalize, symlinks resolved, to one of the Hive's **plain** folders or a
  subfolder of one, and the joined target's parent is canonicalized again and re-checked.
- No destination inside a git work tree or a `.git` directory, whatever the folder is called.
- Each of `names` is a single path component: no separator, no `..`, no leading dot.
- Files are created with `O_EXCL`, so a name that appears between check and write is a
  conflict (it gets a suffix, §10.6), never an overwrite.

No agent writes a plain folder directly (§6.1): delivery by maiTerm is the one path in.

**The Overlord engine skips Hive tabs.** The coordinator already supervises its workers, and two
supervisors driving one agent is the double-drive problem `docs/overlord.md` §9.1.2 solved for
escalations. But a Hive is **not** made `overlord_exempt`: that flag switches off far more than
the engine. The engine gets its own skip, by `is_hive` / `hive_role`, covering rules, rituals,
`driveTab` and escalations, and nothing else.

| Gated today on `overlord_exempt` | Evidence | In a Hive |
|---|---|---|
| Overlord rules, rituals, `driveTab`, escalations | `docs/overlord.md` | **Skipped**, by the engine's own `is_hive` check |
| Stack tools (`resolveStackScope`: "exempt from agent tooling") | `claudeCode.svelte.ts:1022` | **Kept**; workers within §7.2's limits |
| Watch scripts (`scriptHome`; `watch.rs` skips exempt workspaces) | `followUps.svelte.ts:438`, `watch.rs:331` | **Kept** |
| Relaunching an exited agent for a follow-up | `followUps.svelte.ts:518` | **Kept**, through the Hive launch builder (§11.1) |
| `answerTabPrompt` (refuses an exempt target; Overlord-only anyway) | `claudeCode.svelte.ts:340` | Not used: the coordinator has `hiveAnswerWorker`, authorized in Rust by coordinator identity (§7.4) |
| Follow-up delivery needs `follow_ups_live()` (Overlord on) | `state/workspace.rs:2336` | `⟦HIVE RUN⟧` results and Hive follow-ups go through `deliver_to_agent` and are **not** gated on `follow_ups_live()`: a Hive works with the Overlord off |

A human who sets `overlord_exempt` on a Hive tab or workspace by hand gets exactly today's
meaning, the conservative reading: the paths in the table are off for it, and its column says
so. The Hive's own tools, authorized by `hive_role`, are unaffected.

### 7.4 Autonomy: the coordinator decides (decided 2026-10-23)

The default is that **the coordinator makes every decision it can**, and the human is asked only
where a checkpoint says so. The checkpoints are Hive settings, and each one is set to
*Coordinator* or *Ask me*:

| Checkpoint | Default | Notes |
|---|---|---|
| Plan: which workers, how many, in what order | Coordinator | "Show me the plan first" is the Ask-me setting |
| Workers' questions | Coordinator | One asker per question (`docs/overlord.md` §9.1.2), routed as the table below says |
| Workers' permission prompts | Coordinator | Within the allowlist below |
| Landing | Coordinator | Gates who calls `hiveLand` within the landing mode, which is fixed at creation (§3). In the integration mode it gates lands into the Hive's branch, and is the queen's by default there too (Darryl, 2026-11-18, §8.3) |
| Picking finals in the gallery | Coordinator | Creative Hives often set this to Ask me |
| Adding a dependency, changing a public interface | Coordinator | Listed so a Hive can tighten them |
| What workers may use: hosts, database sockets, tools | Coordinator | `hiveChangeSettings`'s grants (§3.4), so a worker that needs a website or a local database isn't left waiting for the human |
| Changing any other Hive setting | Ask me | `hiveChangeSettings` (§3.4); handed over, she sets anything but a checkpoint, a budget raise or switching push after land on |

**The worker check** (Darryl, 2026-11-21, `hive/health.rs`). Every
`settings.autonomy.health_check_minutes` (15 by default, 0 for never; Autonomy, or the queen's
`hiveChangeSettings`), each active Hive's queen is shown the workers that may be stalled, as one
⟦HIVE CHECK⟧ notice with what to do about each. That means a worker failed or stopped, a prompt on
its screen, a blocker on its task, or nothing from it for the whole interval, a reported worker
nobody landed included. Nothing is sent while every unfinished worker worked within the interval,
so a healthy Hive spends no turn. It is the net under the event-driven checks (`quiet.rs`), which
kept missing stalls. Memory only: after a restart the first check comes an interval later.

Spending past the budget and pushing are not checkpoints: spending is never delegable (below),
and no agent pushes (§7.3).

What never moves to the coordinator, whatever the settings (Rust refusals by tab identity, not
words in a brief):

- creating a Hive, raising the budget, changing a checkpoint (§3.4: always a card), and
  **spending past the budget**;
- Claude's workspace-trust dialog (`trust_dialog_open`) and the plan dialog, whose rows are mode
  changes;
- any prompt option that persists a setting or a rule, or changes a mode (below);
- pushing (§7.3): the queen's own `git push`, and switching push after land on (§3.4: always a
  card; switching it off is a Settings change);
- delivering into anything but a Hive plain folder, and overwriting anything (§7.3, §10.6).

Overwriting outside the Hive's folders can't be read off a Bash prompt, so it isn't claimed as
something `hiveAnswerWorker` checks: it is held by the sandbox's write scope (§6.7) and by
maiTerm's own file operations, which never overwrite.

**`hiveAnswerWorker` is an allowlist.** Claude's dialogs offer far more than "always allow" and
"don't ask again": "Yes, and switch to auto mode", "switch to accept edits", the plan dialog's
rows, the outside-read prompt's "block reads… from now on" and "keep allowing" (which write the
user's settings), and the sandbox-escape prompt. A denylist misses the next one. So Rust accepts
only:

| On screen | The coordinator may answer |
|---|---|
| A tool permission dialog | The row whose label is exactly **Yes**, or exactly **No**, or Esc. Any other row is refused |
| An AskUserQuestion | One of the listed options (or several, where the question allows), by label |
| The plan dialog, the trust dialog, the outside-read prompt, a sandbox-escape prompt, anything unrecognised | Nothing: it goes to the human |

The `prompt_id` stale guard and the screen read stay. The 1.5 s guard does not apply: it is a
UI guard against a human's stray click (`PromptCard.svelte`, `BlockerCard.svelte`), not part of
the answer path, and an agent's answer is checked against the `prompt_id` instead.

**One dialog, one route, however it is redrawn** (2026-11-19, `prompts::rekey`). A permission
dialog's `prompt_id` is a digest of the dialog as drawn. On a live worker (2026-11-18) one
unchanged Bash dialog got a new digest every few seconds: each was routed and told as a new
prompt, the old one closed as unanswered, and all three of the queen's answers were refused as
stale, so it fell to the human. A route now also records the call the dialog belongs to
(`PromptView.asking`: the `tool_use_id` of the ONE call the gate ledger says asked,
`GateLedger::asking`; none when no call asked or several did). A new key whose dialog is the same
call's takes over its route — routing, the lapse sweep and `hiveAnswerWorker` all check it first —
keeping the route's timeout, which is re-armed under the new key, and telling nobody again. An
answer by any key the route held goes to the dialog on screen now. Another call's dialog is still
refused as stale. What changes the digest was not found (a probe of a default-mode dialog redrew
nothing); this follows the call, whatever it is.

**Who a worker's need goes to.** One channel per question, so nothing reaches the human twice:

| A worker needs | Goes to | How |
|---|---|---|
| An answer to a question | The coordinator; the human if Workers' questions is Ask me | A **blocker** on its task (the worker's priming and `blocker` field say "your coordinator"). Rust routes it by the checkpoint. Answered back by `hiveMessageWorker` or, from the human, as a blocker answer |
| Something done (an `action` blocker) | The coordinator first, as a question (2026-10-31); the human if Workers' questions is Ask me | The queen can't act as the human: she handles it with her own tools, refuses it with new instructions, or raises her **own** blocker to the human. `hiveAnswerWorker`'s free text closes it as hers ("Decided by your coordinator", logged `by: coordinator`); only the human's own answer is logged "Done by the human". A `Budget:` one stays the human's |
| A permission prompt answered | The coordinator; the human if Workers' permission prompts is Ask me | `hiveAnswerWorker`, within the allowlist |
| Money: a spend past the budget (§10.3) | **The human**, always | A `decision` blocker whose question starts `Budget:` (no new blocker kind, which an older build would drop; `gallery::budget::is_budget_question`, step 8f). Mislabelling only ever sends a question to the human, the safe direction |
| A sandbox block (a host or path refused, §6.7) | The coordinator, as an `action` blocker maiTerm files | She grants a host with `hiveChangeSettings` (at once, within Rust's limits, logged for the human, the blocker answered as hers), refuses it with new instructions, or raises her **own** blocker to the human (§14.16) |
| To say it can't go on | The coordinator | `hiveReport {status: "blocked"}`: a status, not a question; the card reads **Blocked** (§4.3) |

`replyToOverlord` is withheld from workers (§7.2), and AskUserQuestion in a worker is answered by
the coordinator like any on-screen prompt. While a checkpoint is Coordinator, the worker's
blockers and prompts show to the human as **With coordinator**: read-only, with a take-over
action that moves that one question to the human.

**What it costs.** Answering prompts is new authority for an agent. A permission dialog appears
when auto mode judged an action worth asking about, and a coordinator persuaded by a worker's
transcript (a prompt injection carried in from a web page, say) could approve it. The allowlist
and the never-delegated list keep the worst outcomes out of reach, every answer is logged
(§7.6), and setting the checkpoint to Ask me puts the human back in front of every prompt.

**Worker text is data.** Everything a worker writes that maiTerm delivers (reports, verdicts,
blocker text, issues) reaches the coordinator framed as that worker's words. Rust escapes any
`⟦…⟧` frame and any line-leading `[maiTerm]` in it first, so a worker can't forge a
`⟦HIVE RUN⟧` result or "[maiTerm] The human answered".

**The coordinator never blocks the Hive on the human.** An AskUserQuestion in the coordinator's
own tab would stop its whole turn, and with it every worker waiting for a decision. So the
coordinator asks with a **task blocker** (`docs/tasks.md` §3.1: a `decision` with options and
the one it recommends) and keeps coordinating everything else. The question reaches the human in
the coordinator's column, the Loom's Decisions and the phone. The answer comes back typed as
"[maiTerm] The human answered", which is already how blockers work.

### 7.5 Learning from the human's decisions

Every decision that reaches the human is a lesson, and the Hive keeps it as a **precedent**:

```
precedent: {
  id, hive_id, blocker_id, asked_at, answered_at,
  category,                  // Rust-assigned: the checkpoint it fell under (below)
  label?,                    // the coordinator's free label ("visual style"); never counted
  question, context, options, recommended,   // copied by Rust from the blocker
  answer, reason?,           // the human's answer, and their words if they gave any (Rust)
  rule,                      // the coordinator's wording, shown as such: "When X, choose Y, because Z"
  scope: "hive" | "global",
  cited: n, overridden: n,   // kept by Rust, never by an agent
}
```

- **Recording needs no approval**, unlike the window playbook's proposals, because it can only
  record the human's own answer. `hiveRecordPrecedent {blocker_id, rule}` is accepted only for a
  blocker **the human answered** (a click in maiTerm or the phone, never an agent's answer).
  Rust copies the question, options, recommendation and answer from the blocker; the
  coordinator supplies only the `rule` line, which the Memory view labels as its wording beside
  the human's answer.
- **Precedents are Rust-owned storage**, not memory files: `<app data>/hive/<id>/precedents/`,
  beside `memory/`, outside every `autoMemoryDirectory` and every sandbox allowlist. An agent
  that writes into the memory folder can't make a precedent, and nothing a worker writes is
  "human by definition". The human can read, edit or delete each one in the Memory view.
- **The category is assigned by Rust** from where the decision came from: a held `hiveLand`, a
  routed permission prompt, a gallery final, the plan blocker, a worker question. A free label
  helps search and never counts toward a streak (§7.6).
- **Before asking, the coordinator checks the precedents.** The brief says: if one settles the
  question, decide, and **cite it** in the chat ("Chose the darker grade, per your precedent of
  Oct 23: 'moody over bright for this brand'"). Citing is what makes autonomy auditable: the
  human sees the decision and the reason in one line, and can say no.
- **A correction is a precedent too.** When the human overrides a decision, Rust counts it
  against the precedent that was cited, and the new answer replaces it. A rule that's overridden
  twice is retired by Rust, not tweaked. The `cited` and `overridden` counters are Rust's,
  updated from its decision log, never from an agent's edit (principle 8).
- **Precedents reach the coordinator when it decides, not as a growing brief.** The brief lists
  categories with counts. `hivePrecedents {category?, query?}` returns the relevant ones.
  That's the window playbook's design (handed over on `listEscalations`, never pasted into the
  doctrine), applied per Hive.
- **Global precedents** carry a person's taste across Hives: commit conventions, a visual style,
  how much testing is enough. A global precedent steers every other Hive, so Rust refuses
  `scope: global` from any tool. Promotion is a human click in the Memory view, which shows the
  rule beside the original question and answer; the coordinator may only suggest it in chat.
  Global precedents live in `<app data>/hive/precedents/`, every Hive's coordinator can query
  them, and a citation names the Hive the precedent came from.

### 7.6 Earning more autonomy

Confidence is counted, not felt:

- Only **delegable** checkpoints are eligible (§7.4's table). Nothing on the never-delegated
  list, spending past the budget included, can be earned.
- For each eligible checkpoint set to Ask me, Rust counts, from its own decision log, the
  human's recent answers in that **Rust-assigned** category (§7.5) and how often the
  coordinator's **recommended** option was the one chosen. Free labels never count, so a run of
  trivial questions can't build a streak.
- When the recommendation has been taken **5 times in a row** in one category, and no precedent
  there was overridden in that run, **maiTerm** (not the coordinator) files the offer once, as a
  `decision` blocker on the coordinator's task: "You've agreed with the coordinator's last 5
  calls on *landing*. Let it handle landing from now on?", with options and a recommendation.
  So it waits where every decision does: the coordinator's column, the Loom's Decisions and the
  phone, never a bespoke card. Yes flips that checkpoint to Coordinator. No resets the count, and
  the offer isn't repeated until another 5. The offer is excluded from precedents and streaks.
- It works the other way too. Two overrides of the coordinator's own decisions in one category
  within a day file the same kind of blocker, offering to hand that category back to the human.
- **The decision log** (Hive header → Memory → Decisions) lists every decision with who made
  it (coordinator, by precedent, or the human), the precedent cited, and the outcome. A daily
  digest in the coordinator's chat summarises what it decided alone. It's a setting, on by default.

### 7.7 Roles, briefs, receipts and reviews

What the coordinator spawns is shaped by a protocol taken from agency-agents (§15): typed
handoffs, a reviewer separate from the implementer, a retry cap, and escalation options. It's
expressed as fields maiTerm checks, not Markdown it hopes for.

**Roles.** A role is a short definition the coordinator picks for each worker: *mission*,
*rules*, *deliverable*, *done means*, and the tools it needs. A few dozen lines, with no
persona text. maiTerm ships a **curated catalogue** condensed from agency-agents' divisions
(engineering, testing, design, marketing, game development…), each with its MIT notice and the
upstream commit it came from. The Hive's media roles (image, video, audio, edit) are written
by us, because agency-agents' are advisory: none of them calls a generator or defines what a
finished asset must carry. The catalogue is data. The coordinator's brief lists role names and
one-line descriptions, and the chosen role's body goes into the worker's brief only. It is
**never** installed as Claude subagents: 282 descriptions in every worker's context, each
inheriting every tool, is exactly the bloat to avoid. A Hive's instructions can add roles of
its own. **As built (step 4a)**, the shipped catalogue is thirteen roles written by us
(`source: maiterm`, `resources/hive/roles/*.md`), none copied from agency-agents: backend,
frontend, test, refactor, docs, api-tester, ui-reviewer, code-reviewer, image, video, audio,
edit and art-director.

**Pairings.** Each kind of task has a builder role and a checker role (agency-agents' pairing
table, adapted): backend API → backend engineer + API tester; UI → frontend engineer + UI
reviewer; a hero image → image maker + art director. The coordinator uses the pairing unless it
has a reason not to, and says the reason. Frontend pairs with both ui-reviewer and
code-reviewer (2026-10-31: a live Hive's full-stack frontend task got a ui-reviewer whose brief
was mostly sessions, cookies, API and security). A builder has one reviewer at a time
(`review::spawn_refusal`), so for both the coordinator reviews in turn: after the first passes,
the builder is still reported done and the second is spawned with the same `reviews:`; a land
needs the latest verdict to be a pass.

**The brief** is typed: goal, context (files, assets, precedents that apply), acceptance
criteria (each one checkable), the evidence wanted, what to do when something is missing (stop
and report, never substitute), and attempt *n* of *max*.

**Receipts.** `hiveReport` with `done` is refused unless it carries evidence maiTerm can check:

| Receipt | Checked by maiTerm |
|---|---|
| `commits: [sha]` | Each exists on the worker's branch |
| `checks: [{job, summary}]` | `job` is a `hiveRun` job id (§6.8). Rust checks from its own run log: the job belongs to this worker's task, ran on its branch at a commit at or after the reported tip (the tip is that commit or an ancestor of it), and exited 0, read from the job's service tab (OSC 133 D), never the agent's word. A check with no record is refused |
| `assets: [id]` | Each is in the gallery with this worker's `task_id` (which `galleryAdd` always sets for a worker, §10.3). Assets from an earlier incarnation of the same task count |
| `files: [path]` | Each exists in the worker's folders |

Checks can't come from the worker's own tab: an agent's Bash tool runs as Claude's subprocess,
not at the tab's shell prompt, so it emits no OSC 133, and the activity store keeps one state
per tab with no history (`osc.rs:190-194`, `activity.svelte.ts:56-74`). Reading a Bash exit code
from a hook is an option only after a spike. Until the run queue exists (§16), `done` accepts
only `commits`, `files` and `assets` receipts.

ruflo's rule, adopted: *registered ≠ reachable ≠ healthy ≠ done*. A report that says "done"
without receipts is a report of hope.

**Reviews.** For work where it matters (the role says so, or the Hive's instructions do), the
coordinator spawns a **reviewer** with `reviews: <worker>`. It's a separate session with read
access to the builder's worktree (a detached worktree of the builder's branch) and its assets.
That worktree inherits its repo's trust like every worktree (§6.6), so the dialog is no
safeguard there: the reviewer launches with `--setting-sources user`, and the branch's project
hooks, settings and MCP servers never load.
It answers with `hiveVerdict`:

- `pass`, or `fail` with issues, each one *expected / actual / evidence / fix / files*.
- The builder gets the issues and the rule "fix only these; add nothing".
- **Nothing unchecked passes.** A reviewer that couldn't check something says so, as an issue.
  A gap in the work (a test that doesn't run) is an ordinary issue. A gap in what the reviewer
  was given (no browser, a missing runtime, a port it couldn't reach) is marked
  `environment: true` (2026-10-31: the live Hive's first ui review failed its builder on two such
  gaps, sent them to it as "fix only these", and counted 1/3). Environment gaps never go to the
  builder and never count as an attempt: they reach the coordinator as one line each ("the
  reviewer couldn't check X: why") for her to fix the environment or accept the gap. A verdict
  whose only issues are environment gaps is recorded **inconclusive**, not fail: no attempt, the
  builder untouched, and a land still needs a pass.
- **Three attempts**, then escalation with one of five resolutions: reassign, decompose, revise
  the brief, accept as is, or defer. The coordinator picks one under the checkpoints, and a
  precedent can settle it.
- Gates are **things a command can check** (tests pass, the file exists, the screenshot was
  taken, the render is 1080p and 30 s long). They're never a score an agent asserts ("95% on
  brand"), which agency-agents' gates invite and which only produces made-up numbers.

**Shared files have one owner.** Lockfiles, manifests and other files every task touches
(`package-lock.json`, `Cargo.lock`, a routes table) are each owned by one worker at a time, as
the coordinator assigns. The brief says: if you need a change in a file you don't own, report
it. This is ruflo's governance rule, and it's what keeps parallel landings from colliding on the
same three files.

### 7.8 Fuses

A Hive runs agents unattended, and agents spend the human's Claude plan as well as money. ruflo
learned this the hard way: workers in many worktrees silently drained users' quota. maiTerm
checks these in Rust **before** a worker starts:

- the worker cap (§3.1);
- **spawns per hour and per day**, counted **across every Hive on the machine**, not per Hive
  (decided 2026-10-23): the Claude plan they draw on is shared, so two Hives each under their own
  limits could still drain it together (defaults 60 and 300, raised from 20 and 100 with the
  default cap on 2026-10-27; Projects enforces 200 threads a day
  across all of a user's projects). Each Hive's budget stays its own, and the header also shows
  the total across Hives;
- **a quota breaker**, also machine-wide (below).

**One reservation, under one lock.** Two spawns at once must not both pass the cap. Rust takes
the cap slot, the spawns-per-hour and per-day entries and the breaker check together, under one
lock, **before** any worktree or tab exists, and releases the reservation if the spawn fails or
its window doesn't confirm within a timeout (§7.2). The spawn counters and the breaker's expiry
are persisted in AppData, so a maiTerm restart neither resets the day's count nor lifts a pause.

**The quota breaker.** Claude's own auto-continue after a usage limit is narrower than "Claude
waits and resumes": it needs a subscription and Claude 2.1.234 or later, it takes no prompts
during the wait, it re-arms at most twice, it doesn't start for a reset more than 24 h away (a
weekly limit), and after more than 30 minutes of sleep it needs an Enter. A Hive breaks it
easily, since any delivery into the tab ends the wait. So:

- Every Hive agent's `--settings` installs a **StopFailure** hook (matcher `rate_limit`). Stop
  doesn't fire on an API error, so the Stop hook can't see a limit. maiTerm parses the reset
  time from it.
- When any Hive agent hits a limit, **every** Hive stops starting workers **until that reset
  time**, each coordinator is told, and each header shows "Paused · usage limit until 14:20".
- While the usage-limit wait is on a tab's screen, maiTerm **holds every Hive delivery** to it
  (`hiveMessageWorker`, `⟦HIVE RUN⟧`, reports to the coordinator), so nothing ends the wait.
- After the machine wakes from sleep, the Enter the wait needs is sent through the delivery
  gate (`deliver_to_agent`), never typed blind.
- A **weekly** limit, no subscription, a reset time that can't be parsed, or an auto-continue
  that has stopped (re-armed twice already) **pauses the Hive** and files a blocker for the
  human, the conservative reading: nothing waits on a resume that won't come.

**Overshoot.** The cap and spawn counts can't be overshot, given the lock. The budget can: it is
self-reported (§10.3), and concurrent workers each mid-spend can carry the total past it by the
spends in flight, which the header and the budget field say. Every paid render records its cost,
including ones discarded or failed, so the total is what was spent, not what was kept.

The coordinator is told its remaining headroom with every `hiveListWorkers`.

**What learning may not do** (ruflo's rule, and the window playbook's): nothing the Hive learns
widens its own authority. Precedents are the human's own answers. Earned autonomy (§7.6)
changes a checkpoint only on the human's click. No precedent, memory or role can raise the cap,
the budget, the fuses or a tool's reach.

### 7.9 Model routing with Jev (Darryl's idea, 2026-10-23)

Every worker is a full Claude session, and most of a Hive's cost is which model each one runs
on. A rename across twenty files doesn't need the model a concurrency redesign needs. So before a
worker launches, maiTerm decides its **tier** (model + effort). ruflo's router is a keyword table
with a fixed 0.6 "confidence"; ours uses **Jev**, TypeSafe's System One model: a fast judgment
model that returns typed answers with probabilities, not text. Designed from the live TypeSafe
docs (intent routing, composite scoring, confidence).

**Jev judges the task; code picks the model.** Asking Jev "which model?" would make it guess at
model names, prices and capabilities, which change every few months and which it has no evidence
for. Instead it answers narrow questions about the **task**, and a policy in code (weights and
thresholds the human can see and change) turns those answers into a tier. This is TypeSafe's own
guidance: keep policy in code, decompose broad judgments, keep the signals visible.

**One request per spawn, all questions together** (they run in parallel; TypeSafe measured
batching at about 12× cheaper and 10× faster than separate calls). The `state` is the worker's
brief, role, acceptance criteria and folders, plus what's known about earlier attempts:

| Question | Type | Levels (each a concrete situation, as the Score docs advise) |
|---|---|---|
| `reasoning_depth` | Score | mechanical edit or rename · routine change that follows an existing pattern · new logic in one area that needs several files understood · a design across subsystems, concurrency, or state that must not be lost · open-ended research or architecture with no pattern to follow |
| `ambiguity` | Score | the brief names the exact change and how to check it's done · the brief names the change; a few details are left to a reasonable reading · the brief names the problem or goal; the worker chooses the approach · the brief names only an area or aim; the worker decides what the problem even is |
| `blast_radius` | Score | docs, tests or scratch only · one module, trivially reverted · shared code with many callers · persisted state, auth, money, secrets or migrations; startup or single-instance logic, where a mistake stops the app running; a security boundary (what runs where, who can reach whom) |
| `context_breadth` | Score | one file · one module · several subsystems · most of the codebase |
| `needs_taste` | Noul | Does doing this well depend on aesthetic or editorial judgment (visual direction, copy, tone, a final pick among renders)? |
| `is_design` | Noul | Is the deliverable a design, plan or decision document that later work will build on, rather than code or a routine docs update? |

The `ambiguity` wording above replaced a first draft ("fully specified with checkable
criteria…"). The new wording asks what the brief leaves to the worker, and it halved Jev's
low-confidence answers on that question (20 of 36 down to 9) in spike 12. The two extra
`blast_radius` hazards at the top level are untested wording, added because spike 12's
single-instance-lock and run-where-it-shouldn't fixes scored only 1.7–2.2.

**The policy (code, in Hive settings, defaults shown):**

1. Normalise each Score to 0–1 and combine:
   `difficulty = 0.35·reasoning_depth + 0.20·ambiguity + 0.25·blast_radius + 0.20·context_breadth`.
2. Map to a tier:
   - below 0.25 → **Light** (Haiku, low effort);
   - below 0.50 → **Standard** (Sonnet, medium);
   - below 0.75 → **Strong** (Sonnet, high);
   - otherwise **Max** (Opus, high).

   The tiers name model ids in settings, so a new model release is a settings change, not a code
   change. The defaults are the current Haiku 5.5, Sonnet 5.5 and Opus 5.5.
3. Hard rules, applied after the sum, because "any serious risk" is a condition, not a weight (the
   docs' warning about compensating scores):
   - `reasoning_depth` at 2.9 or above → **Max**. The weighted sum can't reach Max in practice:
     the highest seen in spike 12 was 0.70. Every under-routed hard code task there (an SSH helper,
     file operations with safety rules, an OAuth client, coalesced state saves) scored 2.90–3.02.
   - `is_design` above 0.7 → **Max**. A design doc touches only docs, so `blast_radius` pulled design
     work down a tier, while what it governs is everything built after it. In spike 12 the two
     design docs scored 0.92 and 0.97, and nothing else scored above 0.45;
   - `blast_radius` at its top level → at least **Strong**;
   - `needs_taste` above 0.7 → at least **Strong**;
   - a reviewer runs at least the tier of the worker it reviews.
4. **Uncertainty doesn't buy a bigger model.** A first draft moved the tier up one whenever any
   Score's confidence was under 0.5. Spike 12 showed that rule caused most of the routing error:
   it fired on 20 of 33 tasks, turned a right answer into an over-route 11 times, and fixed a wrong
   one only 4 times. Dropping it alone raised agreement from 11 to 18 of 33. So:
   - one low-confidence Score changes nothing;
   - three or more low-confidence Scores mean Jev can't tell what the task is (it happened on a
     release note). The worker gets the Hive's default tier, marked "routed by default", and the
     coordinator may choose instead. Guessing up from "I can't tell" picked the most expensive
     tier for a version bump.
5. **The cascade.** A worker that fails review, or reports `blocked` because the task is beyond
   it, comes back on its next attempt one tier up (the docs' cascade pattern). Three attempts
   (§7.7) can therefore run Standard → Strong → Max.
6. **Floors and ceilings** per Hive: "never below Sonnet", or "never Opus" when the budget is
   tight.
7. **The coordinator can override**, with `model` on `hiveSpawnWorker`. It must give a reason,
   and the override is logged beside what the router would have picked.

**It learns from outcomes, which is the real advantage over a keyword table.** Every spawn records
the router's inputs and answers (each probability and confidence), the tier chosen, any override,
and the outcome: first-attempt pass, attempts used, escalations, tokens and time, and whether the
human stepped in.
- **v1 shows it.** A routing report in the Hive's Memory view: "Light workers passed review first
  time on 46 of 50 tasks with `reasoning_depth` below 1". The human tunes the weights and
  thresholds from numbers.
- **Later, it tunes itself.** The recorded probabilities are exactly the features TypeSafe suggests
  for a small classical model trained on labelled outcomes. Its suggestions are proposals the human
  applies (§7.8: learning never widens its own authority, and spending is authority).

**Routing is an optimisation, never a dependency.** No TypeSafe key, the API unreachable, or an
answer later than 3 s: the worker launches on the coordinator's choice, or the Hive's default
tier, and the card says "routed by default". A spawn never waits on the router.

**What leaves the machine.** The router sends each worker's brief (task text, file names, the
role) to TypeSafe's API. That's a third party seeing the Hive's work, so routing is **off until
the human turns it on**, with that sentence beside the switch. The API key lives in the OS
keychain, never in preferences or `preference_meta`, never shown to an agent. It moves to the
Secrets Vault when that's built.

**Also later:**
- The same shape can pick a **generator quality** for media: a draft-quality render for
  exploration, the expensive model only for a final.
- It could also decide whether a **question can be settled by a precedent** before it goes to the
  coordinator.

Both have to be measured before either is built.

## 8. Landing

The local stand-in for Projects' pull requests. Both modes start the same way:

1. A worker reports `done`. Its card goes to **Reported**.
2. The coordinator reviews: it reads the report, can read the worker's diff in each repo
   (`git diff <target>...hive/<hive-slug>--<worker-slug>`, the §6.4 name from
   `worktree::worker_branch`), and can send the worker back with
   `hiveMessageWorker`.
3. When satisfied, the coordinator calls `hiveLand {worker, summary, commits: {repo: sha}}`,
   naming the commit it reviewed in each repo. The card goes to **Landing**.

**A land is pinned to the reviewed commit.** A live worker can commit after the review, after the
check, or after the human approves a land card, so "the worker's tip" read at landing time is a
tree nobody looked at. Rust refuses `hiveLand`:

- if a repo's `hive/<hive-slug>--<worker-slug>` tip isn't the sha the coordinator named ("branch moved since
  you reviewed it": review again);
- if the worker's worktree is dirty (`git status --porcelain` non-empty). Uncommitted files would
  count toward a check but never land;
- while the worker is mid-turn. From the call until the land ends, deliveries to the worker are
  held (`deliver_to_agent`), so nothing prompts it to commit underneath the land.

A worker with no git folders (a media task) has nothing to land. Its `hiveLand` just retires it,
since its results are already in the gallery.

### 8.1 Default: land to Base (decided 2026-10-23)

maiTerm lands the worker into Base (main) with no card unless Landing is Ask me (§7.4; and see
agent or execution config, below), in two git steps per repo. Neither one
can touch anyone's uncommitted work (both behaviours checked in a scratch repo, 2026-10-23), and
neither runs in the worker's live worktree:

1. **Bring the reviewed commit up to date, in a temporary worktree.** maiTerm adds a detached
   worktree at the pinned sha, seeded like a worker's (setup, the slim cache seed, §6.5), and runs
   `git merge <Base>` there. A conflict aborts, and `hiveLand` answers with the conflicting files.
   The coordinator tells the worker to resolve them in its own tree and report again, which means
   a new sha and a new review. The land check (if set) then runs on that merge, as a queued job
   (§6.8) under the worker's sandbox profile, and a failure refuses the land with its output. The
   result is the **tested commit**.
2. **Advance Base to exactly the tested commit, by fast-forward only.** Since it contains Base,
   Base moves to it with no new merge:
   - if Base is checked out somewhere (usually the human's main checkout, where other agents may
     be working), `git -C <that checkout> merge --ff-only <tested commit>`. Git refuses if that
     would overwrite an uncommitted change there. **The land then waits**: the card reads
     "Landing · held: main checkout has uncommitted changes to `src/x.ts`", and the coordinator
     is told, rather than anything being stashed or overwritten;
   - if Base isn't checked out anywhere, `git update-ref refs/heads/<Base> <tested> <old tip>`,
     a compare-and-swap that refuses if Base moved meanwhile.

   Then the worker's branch is advanced to the tested commit by the same compare-and-swap
   (`update-ref` from the pinned sha), so the branch holds exactly what landed.

**Base moved between the steps.** A human's or another agent's commit on Base makes step 2 fail
as not-fast-forward, which is not the dirty hold above. maiTerm redoes step 1 and the check
against the new Base, up to **3 attempts**, then holds: "Landing · held: Base keeps moving", and
the coordinator is told. It never loops.

**The land lock.** Lands are serialized per repository, and the lock is held across steps 1 and
2, so two coordinators or two workers can't race. It's an `O_EXCL` lockfile in the repo's git
common dir holding the pid and which build took it (dev or prod), because an in-process lock
wouldn't serialize the dev and prod maiTerms (separate data dirs, one repo). A lock whose pid is
gone is recovered.

After a land, maiTerm moves the coordinator's read copy to the new Base tip, and any new worker
branches from it. Files in the main checkout change under agents working there, the same as when
any one of them commits. The land log (§8.6) records the reviewed sha, the tested commit, and
Base before and after.

**A land that changes agent or execution config goes to the human while Landing is Ask me.** A
worker's commits can add hooks or scripts that run on the human's machine, outside any sandbox, the
next time anyone opens a session, commits or builds there. So Rust checks the diff from Base to the
tested commit for any of these. Under Ask me the land's card names the files, and a change that
differs from what the human approved (Base moved) files a second **Agent request** card. Handed
Landing, the queen decides these lands too (Darryl, 2026-11-21: "if i have set that the queen can
decide lands, i mean she can decide"), and her undo of one goes on without a card. The hiveLand tool
tells her to look hard at such a diff; an Undo's preview names the files. The paths:

- `.claude/**`, `.mcp.json`, `CLAUDE.md` and `AGENTS.md` at any depth;
- `.husky/**`, `.githooks/**`, CI definitions (`.github/workflows/**`, `.gitlab-ci.yml`);
- `package.json` when its `scripts` object changes (compared parsed; a file that doesn't parse
  counts as changed), `.envrc`, `build.rs`;
- any path the human adds to the list in Hive settings.

On approval the land proceeds from the same pinned sha. The queen's Undo whose revert touches these
paths is checked the same way under Ask me; the human's own Undo goes on when its confirmation
showed exactly these files (§8.6). The list errs wide on purpose: a false positive costs one click.

**Batched lands** (§6.8). Workers already passed to `hiveLand` in one repo can land as a batch:
maiTerm builds an integration chain (Base, then each member's pinned sha merged `--no-ff`) in a
temporary worktree, checks it once, and fast-forwards Base to that tested chain under the lock.
For members, step 1 above is skipped and the worker's branch isn't advanced: a member counts as
landed when its merge commit is an ancestor of the new Base. Each member gets its own land-log
entry naming its merge commit. A member that conflicts in the chain, or whose diff trips the
config rule above, leaves the batch and lands alone. A worker that touches several repos batches
only if every repo batches, and the approval mode (§8.3) never batches.

### 8.2 Several repos in one land

There's no atomic commit across repositories, so a worker that changed two repos lands in two
passes:

1. **Step 1 (update + land check) runs in every repo first.** If any repo fails, nothing lands.
   The land locks are taken in folder order, so two multi-repo lands can't deadlock. If any repo
   trips the config rule (§8.1), the whole land waits on one card naming every repo's files.
2. **Then step 2 fast-forwards each repo in folder order** (or in the order the coordinator
   passes). Each repo's change has passed its own check, so landing one without the other leaves
   nothing broken in that repo. If a later repo is held, the card says so ("Landed web; holding
   api: uncommitted changes to `routes.ts`"), and the next `hiveLand` lands only what's left,
   from the same pinned shas.

What can break is the pair: a web change that needs an api change not yet landed. That's the
coordinator's to order, the same as Projects reporting "which PRs need to merge first". The brief
says so, and the land answer always names which repos landed.

### 8.3 Mode: a branch of its own (integration branch)

**Changed 2026-11-18 (Darryl):** this mode was "I approve each land", with Landing forced to Ask
me. What he wanted was a branch the queen lands into freely, and his approval for the land into
main. So Landing is an ordinary checkpoint here, the queen's by default (`default_checkpoints`),
and only Ask me files the card below; an Undo follows who lands (the human's alone only under Ask
me); earned autonomy may offer it. A Hive made before had Ask me forced on it, never chosen, so a
load hands it to the queen once (`Hive::migrate_integration_landing`, marked by
`settings.landing_open`); an Ask me its human picks afterwards stays. What the rest of this section says of "the approval mode" applies
to Landing = Ask me.

With Landing = Ask me, `hiveLand` files an **Agent request** card ("Land *Session store* into *hive/auth*?", with the
diff stat and the coordinator's summary quoted as its reason) in the Loom's Decisions, in the
worker's column and on the phone. It's the existing agent-requests machinery
(`docs/agent-requests.md`): only a human click or a paired phone approves. At the end,
`hive/<slug>` holds the whole result in each repo, and the human merges it into Base or opens
MRs from it, outside the Hive.

The mode is fixed when the Hive is created (§3), because it's a branch topology, not a
checkpoint: switching to land-to-Base later would fast-forward integration merges into Base. In
this mode the Landing checkpoint decides who lands into `hive/<slug>` (above).

**The card is pinned too.** It stores the sha per repo that `hiveLand` named, its diff stat is
computed from that sha, and on approval maiTerm merges **exactly that sha** `--no-ff` into
`hive/<slug>`, never the branch's tip. If the worker's branch has moved since, the card says
"branch moved since you approved" and the newer commits need a land of their own. The merge and
the land check run in a temporary worktree, as in §8.1; `hive/<slug>` then advances by
compare-and-swap, and the land log records the sha.

**The land into Base is the human's card** (Darryl, 2026-11-18; `land/branch.rs`). The queen asks
with `hiveLandBranch {summary}` once the goal's work has landed; the card is a `hive_land` request
with `branch: true`, so the phone shows and approves it like any land card, with no wire change.
It's filed only while the branch holds Base's tip in every repo it lands in (Base that moved since is
merged into the branch first, by a worker, through a normal land and its check), so the land is
`git commit-tree` of the branch tip's own tree with Base and the tip as parents: exactly the files
the card names, which it says were, or weren't, a tree the branch's last land check passed (from
the land log; no new check runs, none could add anything). Approved, each repo goes in order under
its land lock: Base still at the card's tip, the merge commit, step 2's `advance` (a checkout of
Base takes it by `merge --ff-only` and holds over uncommitted work), a `branch` line in the land log
(`by: human`), and the queen told. Nothing is pushed. A Base whose tip is maiTerm's own land of this branch (a `branch` log line
whose branch tip the branch still holds) counts as held, so the second land isn't refused. The
newest waiting card is kept in `branch-land.json` and filed again after a restart. Undo is the human's, by hand (`git revert -m 1`, which the land log
and the refusal name): the Hive's Undo runs its check as a job under a worker's sandbox, and this
land has no worker.

**What "Base" means in this mode** is `hive/<slug>`, everywhere:

| | Land to Base (§8.1) | Integration branch |
|---|---|---|
| Landing target | Base | `hive/<slug>`, by a `--no-ff` merge of the landed sha |
| Coordinator's read copy | Moves to Base's new tip | Its worktree on `hive/<slug>`, moved to the new tip |
| New workers branch from | Base | `hive/<slug>` |
| Post-land check (§8.6) | At Base's tip | At `hive/<slug>`'s tip |
| Undo (§8.6) | The coordinator or the human | `git revert -m 1 <merge>` on `hive/<slug>`, from the land log: the coordinator or the human, the human's alone under Landing = Ask me |
| Push after land (§8.5) | The setting | Off and hidden: `hive/<slug>` is pushed by the human |
| Batching (§6.8) | Yes | Never |

### 8.4 After landing

The worker is retired: the agent exits, and its worktrees are removed **only if clean** (a
pinned land already refused a dirty one, §8). Its `scratch/` is removed only once everything in
it the worker reported is in the gallery. The branches are kept. Its launch record (§11.1) is
kept with the task, for its transcript list.

**A retired worker's chat stays readable** (decided 2026-10-23). Its card moves to Landed or
Retired, and clicking it opens the same chat column, read-only, with a `retired` source (§4.2).
maiTerm appends `{session_id, transcript_path, started_at}` to the task's session list on every
SessionStart, so the list survives the tab's removal, a `/clear`, a resume, a reload and a
restart (§11.2). Rust's `get_task_transcript(hive_id, task_id)` reads only those recorded paths
and renders the sessions in order with a divider between them. The column says "Retired · landed
`a1b2c3d`" in place of a composer. "Why did it do that?" a week later is a click, not a search
through `~/.claude/projects`.

### 8.5 Pushing

Landing is local unless the Hive's **Push after land** setting is on (decided 2026-10-23: a
setting, default off). When it's on, a land to Base pushes that repo's Base to its upstream right
after the fast-forward (once per batch, for a batch). A push that's refused (the remote moved,
auth) doesn't undo the land. The card shows "Landed · push held: <reason>", the coordinator is
told, and the next land pushes both. It never force-pushes.

maiTerm's land path is the only thing that pushes. No Hive agent can (§7.3), and the setting
doesn't exist in the approval mode (§8.3).

### 8.6 Undoing a land (decided 2026-10-23)

Landing straight to main needs a way back. maiTerm keeps a **land log** per Hive: worker, repo,
the reviewed sha, the tested commit, Base before and after, the merge commit for a batch member,
the time, and the coordinator's summary.

- **Undo land** makes a **revert commit** on Base and lands it through the same guarded steps as
  a land (temporary worktree, land check, lock, fast-forward, Base-moved retry). It never resets
  or rewrites history: Base may have moved on, others may have pulled, and a reset can't be
  pushed without force.
  - A land that was a fast-forward is reverted as one commit that applies the inverse of
    `git diff <Base before> <Base after>` three-way onto the current Base. A conflict means later
    work builds on the land, so the undo is refused and goes to the coordinator as fix-forward.
  - A batch member, or an approval-mode land, has its own merge commit: `git revert -m 1 <merge>`.
  - A revert that touches the config paths of §8.1 waits on a human card like the land did.
- **Where Undo lives:** the land log, the worker column's menu, and `hiveUndoLand {land}` for the
  coordinator. **Never on a card** (§4.3): cards are re-laid-out constantly, and a stray click
  there would write a revert to main. The human's Undo opens an inline confirmation in place,
  naming the repo, the commits it reverts and the branch it writes to, before anything is
  written. In the approval mode, Undo is the human's alone (§8.3).
- **A land that breaks Base stops landing.** Since every land fast-forwards Base to exactly the
  commit its check passed, the landed tree is the tested tree, and re-running the same check
  there proves nothing. So the **post-land check** is the land check run on Base's tip alone, as
  a queued job (§6.8) in a temporary worktree seeded like a worker's, not in the read copy (which
  has no setup and is the coordinator's). It runs when a land check fails, to tell a broken worker
  from a broken Base, and after any land whose landed tree's hash differs from the tested one.
  When Base alone fails, the lands since Base last passed are marked *suspect*, every further
  land in that repo is held, and it goes to the coordinator first (undo, or fix forward with a
  worker). It goes to the human only if the coordinator can't settle it.
- Undoing a land doesn't reopen the worker. The coordinator decides whether the work comes back
  as a new task.

## 9. Shared memory

**Mechanism: Claude's own auto memory, pointed at one directory.** Every Hive agent's launch
settings (§11.1) carry `"autoMemoryDirectory": "<app data>/hive/<id>/memory"`, an absolute path (the only
kind Claude honours, per the auto-memory memory). That gives, natively:

- Each agent reads `MEMORY.md` at start and opens individual files when it needs them, which is
  exactly Projects' progressive load.
- Each agent writes memory files with the runtime's own memory behaviour, and a configured
  directory **gets write permission without prompts**. A symlinked one doesn't, which is why
  it's a configured path and not a symlink.

Why redirect at all: Claude's default auto memory is keyed by git repository and **shared across
all its worktrees**. Left alone, the Hive's workers would write into the human's everyday memory
for that repo, which every other session there reads. With several folders there would also be
several memories, not one. That's also why the settings are **re-passed on every launch**
(§11.1). Resumed without them, an agent's recorded system prompt still names the Hive's folder,
but the write exemption is gone (manual and acceptEdits deny the write; auto allows it), and
after its **first compaction** the agent switches to the per-repo default and writes into the
human's memory (spike 1, §13.1). The leak starts at that compaction, not at the resume, which
makes it easy to miss; so every Hive relaunch goes through the launch builder.

What maiTerm adds:

- **`MEMORY.md` exists from the start.** maiTerm creates it, with its fences (below), when the
  Hive is created (§3). Two sessions that both created it with Write lost one session's index
  lines: a Write to a file that doesn't exist yet gets no "modified since read" check. Once the
  file exists, Edit's stale-read check makes a second writer re-read, and nothing was lost
  (spike 5, §13.1).
- **Index rebuild.** Several agents editing one `MEMORY.md` at once can still lose updates.
  maiTerm watches the directory and **regenerates its section of `MEMORY.md` from the files'
  frontmatter**. It parses Claude's own formats: an index line is `- [Title](file.md) — hook`, and
  a memory file carries frontmatter `name`, `description` and `metadata {node_type, type,
  originSessionId, modified}`. The brief tells agents to write files and leave the index to
  maiTerm, but Claude's own auto memory writes a pointer line in that format to `MEMORY.md`
  whenever it saves a file, and no brief stops that. So the rebuild expects agent lines and
  absorbs them rather than fighting them.
- **The file has fenced sections.** Block HTML comments mark them:

  ```
  <!-- maiterm:kept:begin — human and pinned lines; maiTerm never rewrites these -->
  ...
  <!-- maiterm:kept:end -->
  <!-- maiterm:index:begin — generated from the files; edit the files, not these lines -->
  - [Session store decision](session-store.md) — Redis, not Postgres · coordinator
  <!-- maiterm:index:end -->
  ```

  On each rebuild, a line outside both fences is sorted:
  - A line that links a memory file in the directory is an **index entry**: it's absorbed into
    that file's generated line (the file's frontmatter wins), so agent pointer lines never pile
    up or duplicate.
  - A line that links nothing is moved, verbatim, into `unfiled.md` (itself a memory file,
    provenance `unknown`), and the Memory view offers it to the human to keep, pin or delete.
    Moving is not dropping.
  - A human's edit through the Memory view, or a line the human pins there, goes in the kept
    block.
- **The rebuild never loses a line it didn't write.** ruflo's index curation once replaced a
  hand-kept 75-line `MEMORY.md` with a 6-line stub. Its fix, adopted: a rebuild may add, reorder
  and fold its own lines, and never rewrites the kept block. Claude loads only the first 200
  lines or 25 KB of `MEMORY.md`, so the budget goes to the kept block first, and the generated
  index gets what's left, one line per file. Over that, the oldest generated lines **fold** into
  one dated archive line linking an `archive-<date>.md` index, so every file stays reachable; a
  fold isn't a drop. If the kept block alone passes its cap (60 lines or 8 KB), or a rebuild would
  drop a line for any other reason, it writes `MEMORY.generated.md` beside the file instead, and
  the Memory view says why.
- **Write protocol.** A rebuild runs debounced after the last change in the directory. It reads
  `MEMORY.md`, builds the new text, writes a temp file in the same directory, and renames it over
  the original only if the file still has the content it read; if an agent wrote in between, it
  starts again from the new content. The Memory view's edits go through the same writer.
- **Provenance comes from maiTerm, not from the file.** Frontmatter is agent-editable, so a
  `writer:` field in it, or Claude's own `originSessionId`, proves nothing. Rust keeps each file's provenance in its own record,
  beside `memory/` and outside every agent's write scope: a change matched by path and time to a
  Write/Edit tool event (PostToolUse) from a Hive tab is that tab's (`coordinator` or the
  worker's title); an edit through the Memory view is `human`; anything else (a Bash write, a
  change no tool event explains) is `unknown`. The index line shows Rust's value. Agents weigh
  "the human said" above "a worker concluded", and nothing in this directory is human by
  definition: **precedents aren't memory files at all** (§7.5). They live in Rust-owned storage
  outside every `autoMemoryDirectory` and sandbox allowlist, and are never indexed here. ruflo's
  provenance column is the model for this.
- **Mid-task visibility is by message.** Agents read memory at start. A decision that running
  workers need right away goes from the coordinator to them with `hiveMessageWorker`. The brief
  says so, and nothing pretends running agents see memory live.
- **The Memory view** in the Hive header lists the files, and lets the human read, edit and
  delete them. Projects started without this and was criticised for it.

Memory holds **notes** (decisions, requirements, pitfalls, the style the human wants). The
gallery holds **results**. Repo rules stay in each repo's `CLAUDE.md`, which every worktree has
because it's a checkout.

## 10. The gallery

### 10.1 What it's for

Everything a Hive produces that isn't a commit: images, video, audio, documents (reports,
PDFs, decks), 3D files, and for code Hives too, screenshots, recordings and test reports.
It replaces the earlier "Library" folder idea.

What it borrows from Higgsfield's library: one place where every generation lands, newest
first; browse by kind; every item keeps the **recipe** that made it (prompt, model, settings),
so you can iterate from it; variations stack under their original; favourites and collections
for the ones you keep. What it adds for a team of agents: who made each asset and for which
task, and a one-click path from any asset back to the agent's chat.

### 10.2 The asset

```
Asset {
  id, kind: "image" | "video" | "audio" | "document" | "model3d" | "other",   // string, not enum
  file, mime, bytes, width?, height?, duration_ms?,
  title, caption?,
  made_by: { tab_id, role, worker_title } | "human",
  task_id?, created_at,
  recipe?: { tool, model?, prompt?, negative?, seed?, params?: json, source_url?, cost_usd? },
  parents: [asset id],          // what it was derived from: a variant, an edit, an upscale, a cut
  status: "" | "picked" | "final" | "rejected",
  purpose: "deliverable" | "proof",
  starred, tags: [string], collections: [collection id],
}
Collection { id, name, asset_ids (ordered), cover? }
```

- **Purpose** (2026-11-05, Darryl's call): why it was filed. A **deliverable** is what the Hive
  made for its human; **proof** is a worker's evidence (screenshots of its app, test reports,
  working notes), filed because a done report needs receipts. A code or setup Hive's proof
  buried a media Hive's renders, and the kind tabs can't separate them (a screenshot is an
  image), nor should collections (they are the human's and the Queen's picked groups). Workers
  say it on `galleryAdd`; left out, `guess_purpose` decides: a file from `hiveScreenshot`'s
  folder, a title with "screenshot", or a Markdown/text/log/JSON file is proof, the rest a
  deliverable. Assets filed before the field (and any an older build files) get the same guess
  when the index next opens. Proof still counts as a receipt.
- **Immutable.** An asset's file never changes. An edit, an upscale or a re-cut is a **new asset
  whose parent is the old one**, and that lineage is how variations stack. The store's files are
  written read-only, so an agent that tries to edit one in place gets an error rather than
  silently changing history.
- **Stored in** `<app data>/hive/<id>/gallery/`: files by id, `thumbs/`, and a SQLite index
  (maiTerm already ships SQLite for maiLink). The index is Rust's alone.
- **Adding copies the file** with an APFS clone (`clonefile`) where possible, so a 2 GB render
  costs no disk until one copy changes, and the asset outlives the worker's `scratch/`.

### 10.3 How agents make and file assets

**Making** is whatever the Hive's agents can really run. The sheet's **Tools** row (§3) detects
these, in this order (decided 2026-10-23), and the brief carries them as a capability map
(docs/hive-media.md §10), so the coordinator plans with real tools:

| Kind | Detected how | Examples |
|---|---|---|
| Hosted generation APIs as MCP servers | The agents' MCP config, including entries served by maiTerm's MCP proxy (`docs/mcp-proxy.md`) | Higgsfield (one MCP, 30+ image and video models), fal.ai, Kling, WaveSpeed AI, Kie.ai |
| Skills | `SKILL.md` folders the agents load (user and project scope) | The `/generate` skill (Sabrina Ramonov's, built on a RoboNuggets guide: picks the cheapest capable model on Kie.ai, quotes the cost, keeps a cost ledger), RoboNuggets' `higgsfield-skill` and `seedance-skill`. The sheet offers `/generate` as an optional install to boost what a Hive can make |
| Local CLIs | On `PATH` | ffmpeg, ImageMagick, sox, Blender |
| Local ComfyUI | Its API answering on its configured port | Workflows run through the HTTP API, reached through an MCP server or a `hiveRun` job (a `gpu` resource), since a worker's localhost is closed by default (§6.7) |

An agent renders into its `scratch/`. A generator that answers with a URL is downloaded there
first, and a skill that writes to a folder of its own is pointed at `scratch/` where it allows it.
The agent then files the result. A local MCP server maiTerm runs itself (MiniMax, Meshy:
docs/hive-media.md §12.1) saves into its own output folder instead, which joins the Hive's output
folders when the tool is added (§3.4), so the agent files from there.

**Paid generation spends real money**, and a Hive can run many workers at once. So a Hive has a
**budget** (sheet and settings, in dollars; default $10):

- An asset's recipe carries its **cost** where the generator reports one. The `/generate` skill
  and most hosted APIs quote before running. The Hive header shows the running total against
  the budget.
- The brief carries the budget and the rule: **before a spend that would cross it, stop and ask
  the human** with a task blocker (a Needs-you card), never decide alone.
- A skill's own "approve this cost?" question, asked inside a hidden worker, arrives as a
  Needs-you card like any other question. The Hive's instructions can pre-approve spends under a
  per-item amount so workers don't stall on every 3-cent frame.
- **Every paid render counts, kept or not.** A discarded or failed render cost the same, so it
  is recorded too: a `galleryAdd` with no `path` and a `recipe.cost_usd` records a spend only (a
  ledger row, no asset). The total is what was spent, not what was kept (§7.8).
- This accounting is **self-reported**. maiTerm can't see inside an API call an agent makes
  directly, so the budget is a rule agents follow plus a total the human watches, not a wall.
  Concurrent workers each mid-spend can carry the total past it by the spends in flight (§7.8).
  The only hard limit is the provider account's own credit, which is why the sheet says so next
  to the field.

**Filing**, all Hive agents:

| Tool | Does |
|---|---|
| `galleryAdd {path?, title, kind?, purpose?, recipe?, parents?, tags?, collection?, caption?}` | Files one asset (or several, as a list). `task_id` and `made_by` come from the caller's identity, never from arguments. Answers with the asset id. With no `path`, records a spend only (above) |
| `galleryList {kind?, purpose?, made_by?, task?, collection?, status?, tag?, query?, limit?}` | Assets as data, newest first |
| `galleryGet {id}` | One asset with its recipe and lineage, and the stored file's path, to use as an input |
| `galleryTag {id, tags?, status?, starred?, purpose?}` | Workers may tag, star and set a purpose; `final` and `rejected` are the coordinator's and the human's |
| `galleryCollect {collection, add?, remove?, order?}` | Coordinator: build and order collections ("Storyboard v2", "Shortlist") |
| `galleryDeliver {assets \| collection, folder, names?}` | Coordinator: §10.6 |

**`galleryAdd` takes a path only from the caller's own folders**: its `scratch/`, its worktrees,
the system temp directory, or an **output folder the human listed** in Hive settings for a tool
that writes only to its own place (a local MCP server's folder is listed when its tool is added, §3.4;
it is shared by every Hive using that server). It's matched whole against the canonical path, with symlinks
resolved first (the path-authorization memory: never a prefix test). The rule **prevents
accidents**, not a determined agent: anything an agent can read it can copy into its `scratch/`
first, and file from there. So a gallery asset is treated as no more private than the agent's
transcript (`docs/secrets-vault.md` §10.1), and the gallery, which the phone reaches later, is
not a place secrets are kept out of by this rule. The other residual channel is a worker's
allowlisted network hosts (§14.16): a host a generator needs can also receive a file.

Every agent's brief says: anything you produce that a person would look at goes in the gallery,
**with the recipe that made it**. A render without its prompt and settings can't be iterated
on, and iterating is the point.

The human adds assets too, by dropping files on the gallery (references, mood boards, footage).
They're `made_by: "human"`, and the coordinator can hand them to workers as `inputs`.

### 10.4 The gallery view

It takes the board's place (Board · Gallery in the header); the coordinator column stays on the
left.

```
┌ COORDINATOR ──────┬─ GALLERY ───────────────────────────────── 🔍 prompt, title, tag ─┐
│ You: three more   │ All · Images · Video · Audio · Docs      Group: Task ▾   ▭▭▭ size │
│ like the second,  │ ┌ filters ─┐ ┌──────┐┌────────────┐┌──────┐┌──────┐               │
│ warmer light      │ │ Made by  │ │      ││            ││ ▶ 0:12│ │ ≋≋≋≋ │               │
│                   │ │ Task     │ │  ★   ││   final ✓  ││      ││ 2:04 │               │
│ [▣ hero-2.png]    │ │ Status   │ └──────┘└────────────┘└──────┘└──────┘               │
│ [ message… ]      │ │ Starred  │ ┌────────────┐┌──────┐ ⧉3 variants                   │
│                   │ │ Tags     │ │            ││      │                               │
│                   │ │ Collect. │ └────────────┘└──────┘                               │
└───────────────────┴──────────────────────────────────────────────────────────────────────┘
```

**The grid.** A masonry layout that keeps each asset's aspect ratio (images and video), with a
size slider. It's virtualized, because a media Hive reaches thousands of assets. First comes
the purpose switch, **For you** (the default: deliverables), **Proof** or **All**, a view like the
kind tabs that Clear all keeps; the selection's menu moves assets between them. Then kind tabs,
search, Group, Variants and Size run across the top; under them the filters (Made by, Task,
Status, Starred, Tags, Collection, Trash) sit on one wrapping row, and the ones in force show as
removable chips with Clear all. Search covers titles, prompts and tags. **Group by** None, Task,
Worker, Day or Collection. The grid has the whole width: nothing beside it.

**The selection strip** (2026-10-31, Darryl's review) sits under the filters at one fixed
height, so selecting never moves the grid. With nothing selected it counts the assets and says
how to act; with a selection it says how many and offers Star, Pick, Add to collection, Compare
(two to four), More… and Clear. A selected tile has an accent frame, an inset picture under an
accent wash and a filled check; with anything selected every tile shows its check circle, which
adds or removes it.

**The selection's menu** (`selectionMenu`, galleryCurate.ts) is the one place every action
lives: right-click a tile (outside the selection it selects that tile first, as Finder does), the
context-menu key or Shift+F10, More… in the strip or the viewer. One asset gets Open large,
Iterate, Reveal and Copy path; several get Compare and the bulk actions. The questions an action
asks (tags, a new collection's name, how an export lands) float over the bottom of the gallery.

- Images: the thumbnail.
- Video: a poster frame. **Hovering scrubs** through a frame strip, and holding plays muted.
- Audio: the waveform with its duration. Click to play in place.
- Documents: a first-page thumbnail with a type badge.
- Badges: star, final ✓, rejected (dimmed), and a stacked edge with **"⧉ 3 variants"** where an
  asset has children. The children fold under their original unless "Show variants" is on.

**New assets stream in** as agents file them, by a window-scoped event, with a brief highlight.
**Following** (on by default while agents are working) keeps the newest in view.
Scrolling away turns it off, the way a terminal stops following when you scroll up.

**The viewer** opens over the whole gallery area (never over the coordinator). It is both the
detail view and the Space preview: Space, Enter or a double-click opens it; Space, Escape or ×
closes it; arrow keys step through the grid's order. The grid stays mounted under it.

- The media fills the area: an image fits it (never past its own size), a click or 100% shows
  it pixel for pixel, the wheel zooms about the pointer, a drag pans. `<video>` with frame
  stepping, `<audio>` over its waveform, a document's first page.
- Star and Pick / Final / Reject in its bar; everything else in More… and right-click.
- **Info** (an (i) button and the I key) is a drawer over the media's side, closed by default and
  remembered for the session, holding what follows:
- **The recipe**: prompt (with copy), model, tool, seed, settings.
- **Made by** the worker and **for** the task, each a link that opens that worker's column
  (principle: every result is one click from the agent that made it).
- **Lineage**: a strip of parents ← this → children.
- Actions:
  - Star; Pick / Final / Reject.
  - Add to collection.
  - **Iterate**: attaches the asset to the coordinator's composer, with the recipe quoted, ready
    for "three more like this, warmer light".
  - **Send to worker…**: attaches it to a worker's composer.
  - Reveal in Finder, Copy path, Export….

**Compare.** Select two to four assets, then Compare: side by side, video playback synced, audio
A/B switched by a key. Picking a winner from variants is most of the work in a media Hive.

**Multi-select** with bulk star, status, tag, collect and export. Dragging assets onto any
composer attaches them, through the composer's existing attachments
(`lib/composer/attachments.ts`), so the agent receives paths it can open.

**Keyboard:** arrows move (Shift extends), Cmd/Ctrl+A selects all, Space or Enter opens the
viewer and Space closes it, Escape closes the viewer or clears the selection, F stars, 1/2/3 set
Pick/Final/Reject, C compares the selection, I toggles the viewer's info, the context-menu key or
Shift+F10 opens the selection's menu, and Space plays or pauses in a comparison. These bare keys act only
while focus is inside `[data-gallery]`, never in an input, a textarea or a composer, and inside
`[data-gallery]` only `isAppShortcut` keys reach the app, as `[data-filetree]` does for Files
(§4.6).

### 10.5 Thumbnails, metadata, serving

- Rust generates thumbnails and reads metadata when an asset is filed, off the main thread.
  - **macOS**: QuickLook (`qlmanage -t`, present on every Mac) gives thumbnails for images,
    video, PDF and Office files with no install, in 0.15–0.4 s each. For audio it gives only a
    generic icon (spike 7, §13.1).
  - **ffmpeg/ffprobe**, when installed (they are here), add dimensions and duration, video hover
    strips and **audio waveforms** (`showwavespic`, about 0.1 s). A hover strip is made with
    parallel seeks, one per frame, or `-skip_frame nokey` (keyframes only), **never a full
    decode**: for ten frames of a long video, a full-decode `fps` filter took 3.6 s, parallel
    seeks 1.4 s and keyframes 0.47 s. Without ffmpeg, an audio tile shows the kind icon.
  - **Windows/Linux**: ffmpeg plus the `image` crate.
  - With neither tool, a tile shows a kind icon and the title. Nothing is required.
- **Serving.** Nothing serves local files to the webview today: the asset protocol isn't enabled
  (no `protocol-asset` feature in `Cargo.toml:19`, no `assetProtocol` in `tauri.conf.json`), and
  both CSPs (`tauri.conf.json:28`, `tauri.dev.conf.json:5`) block it. maiTerm registers its own
  **`gallery://<hive id>/<asset id>`** URI scheme (`http://gallery.localhost/...` on Windows),
  served by Rust **by asset id**: the handler looks the id up in the Hive's index and opens only
  that stored file, so no path from the webview ever reaches the filesystem. It answers `Range`
  requests, which video seeking needs, and thumbnails are `.../<asset id>/thumb`. Both CSPs add
  the scheme to `img-src` and a `media-src`. This is the conservative choice over enabling the
  asset protocol with a per-Hive `allow_directory` scope, which would put a filesystem scope in
  the webview's hands; that stays the fallback if the scheme can't stream large video.

### 10.6 Delivering assets into folders

`galleryDeliver` is the media counterpart of landing: chosen assets (or a collection, in order)
copied into a folder, with names given or derived from titles.

- **Into a plain folder:** new files only. A name that exists gets a suffix, and **overwriting is
  the human's** (Export… with Replace).
- **Into a git folder:** not written directly. The coordinator spawns (or messages) a worker to
  put them into its worktree, and they arrive by landing, so the commit is reviewable like any
  other change. That covers "put the final icons in `web/public/icons` and wire them up".

### 10.7 Lifecycle

- Rejecting doesn't delete. **Delete** moves an asset to the gallery's trash; the human empties
  it.
- Deleting a Hive keeps its gallery unless the human ticks "also delete the gallery (4.2 GB)" in
  the delete sheet.
- The phone gets the gallery later (maiLink already sends files, `sendFilesToPhone`). A gallery
  feed is a protocol change, so it bumps `protocolVersion` (`docs/mailink-protocol.md` §13.5).

## 11. Lifecycle

### 11.1 The Hive launch record, and one builder for every launch

A Hive agent's first launch carries everything that makes it a Hive agent: `--add-dir` for each
of its folders and the gallery (§6.3), with `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1` so
each added repo's `CLAUDE.md` loads (confirmed, spike 6, §13.1); `--settings` with the memory
directory (§9), the sandbox and the Write/Edit deny rules (§6.7), the push denies (§7.3) and its
hooks (below); for a worker or reviewer, `--strict-mcp-config` with only the MCP servers it
needs (§6.8) and its tool set (WebFetch removed where the role doesn't need it, §6.7); its env,
including `CLAUDE_CODE_TMPDIR` (§6.7); `--model` and `--effort` (§7.9); and for a reviewer
`--setting-sources user` (§6.6). The coordinator (since 2026-10-26, §7.1) has no sandbox, no
`--strict-mcp-config`, no `--tools` and no `--setting-sources`: every setting source and the
account's MCP servers load for it, as for any of the human's tabs. Every **re**launch today uses the generic
`claude --resume %claudeSessionId` (`agents/resume.ts:104`, `triggers/defaults.ts:5`): session
restore (`+page.svelte:226-254`), tab and workspace resume (`workspaces.svelte.ts:369-374`),
reload, a follow-up relaunch (`followUps.svelte.ts:534`), `recoverTab`. And agent init writes
that generic command over the tab's auto-resume unless it's pinned
(`agentState.svelte.ts:501-507`). After any restart, a worker would come back without its
folders, unsandboxed, at medium effort, and, from its first compaction, writing into the
human's per-repo memory (the leak §9 exists to prevent; spike 1, §13.1). So:

- **Rust persists a launch record per task**, in `<app data>/hive/<id>/tasks/<task id>/`:
  runtime, model, effort, cwd, the current add-dirs, the env maiTerm sets, the setting sources,
  the path of a per-agent settings file beside it, and the task's session list (§4.2). It never
  holds a credential: the account env comes from the normal spawn path at each launch (§6.6,
  `docs/login.md`).
- **One builder**, `hive_launch_args(record, resume)`, rewrites the settings file from the
  record and builds the whole command line, with `--resume <session>` or without it. It's the
  only way a `hive_role` tab's agent starts: first launch, every relaunch path above,
  `hiveRestartWorker` and waking a Done Hive (below). The folders and allowlist can change during
  a Hive's life (a folder added, the Tools row re-detected), and the builder reads the current
  record each time.
- **Every relaunch re-passes everything**, the settings included, never only `--resume`. In
  particular **`--effort` on every relaunch**: on resume Claude keeps the model but effort falls
  back to medium (spike 11, §13.1). `--model` is passed too, so the record, not the resumed
  session, decides it.
- **Every hook in a Hive tab is `type:"command"`.** The sandbox breaks localhost http hooks
  (spike 9, §13.1), so in a sandboxed tab maiTerm's global http hooks fail silently: no agent
  state, no permission card, no Stop. The settings file therefore installs command-hook versions
  of all of them: maiTerm's state, permission-ledger and PreModelSwitch hooks, the fail-closed
  PreToolUse deny (§6.8), the WebFetch host check and the `PostToolUseFailure` block detector
  (§6.7), and the StopFailure hook (§7.8). Each is the same maiTerm-owned script, outside every
  writable path and on `denyWrite`; localhost is opened by port only, if ever (§6.7), never to
  make http hooks work. **As built (step 3):**
  - The script is `<app data>/hive/bin/maiterm-hive-hook`. maiTerm rewrites it and the `port`
    file beside it on every server bind, and the script reads that file on every call, so a
    restart on a new port can't strand a tab. `$MAITERM_PORT` is only the fallback.
  - Only the gate blocks: `gate` mode (PreToolUse on `Bash|PowerShell|Write|Edit`, `onFailure:
    "block"`) posts to its own route, `/hive/gate`. That route is never deduplicated against the
    mod's copy, because a dropped duplicate answers an empty 200. The script exits 0 only on the
    exact body `allow`.
  - `observe` mode forwards every event the hooks list to `/hooks?via=hive`, PreToolUse for
    every tool included, and always exits 0. So a gated call is posted twice, once to each
    route. Its output is printed only for SessionStart (`prime=1`, the invariant rules) and
    PreModelSwitch.
  - Workers and reviewers load no user settings, so the user's global http hooks don't load
    there at all (a reviewer's `--setting-sources user` reads its own account root's). The
    coordinator loads every setting source since 2026-10-26 (§7.1): maiTerm's global hooks
    fire beside its command hooks, and the server drops their copies for a Hive tab
    (`hive::duplicate_hook_copy`). (Built at step 3 as `--setting-sources project` under
    dontAsk, with the allow list as the whole list; superseded.)
  - The launch line `env -u`s the agent markers and the parent-session variables (a parent's
    `ANTHROPIC_API_KEY` gave "Invalid API key"). Under a managed account it also removes every
    variable that would answer instead of the account's login.
  - `hive_launch_args` itself is pure. `prepare_launch` rewrites the record, the settings,
    `mcp.json` and `brief.md` before every launch.
  - **The tab types only `source '<task folder>/launch.sh'`** (`typed_launch`, 2026-11-09). The
    launch text itself runs past 1,024 bytes, and a line typed before the shell's line editor
    is up meets the tty in canonical mode, where macOS keeps only the first 1,024 bytes
    (MAX_CANON). A user whose shell started slower than the frontend's 500 ms wait lost
    `claude` and the Enter, and the agent never started. `launch.sh` is rewritten on every
    launch, beside `settings.json`, in a folder no worker can write.
- **`hive_role` tabs skip the generic paths**: `handleEnableAutoResume` and the auto-resume
  template migration never touch them, so nothing writes a generic resume command over a Hive
  tab.
- **No record, no launch.** If the record is missing or unreadable, the launch is refused and
  the card goes to **Failed** ("launch record missing"). It never falls back to a generic launch,
  because the fallback is exactly the silent leak above.

Spike 1 proved the mechanism (`--settings` carries `autoMemoryDirectory` with no prompt in
every permission mode). Steps 3 and 4 (§16) aren't done until every relaunch path goes through
the builder, checked after a suspend and resume, a maiTerm restart, a reload and a `/compact`:
`/memory` shows the Hive's directory, the add-dirs are present, the sandbox is on, the effort
is the record's, and maiTerm still receives the tab's hook events.

### 11.2 Events

| Event | What happens |
|---|---|
| Suspend the workspace or a Hive tab | Every Hive tab (or that one) suspends (PTYs killed); worktrees, memory and gallery stay. Cards show Suspended. Its run-queue jobs and leases are released (§6.8) |
| Resume | Each agent relaunches through the launch builder (§11.1), resuming its session **in its own folder**; the coordinator gets a Hive status digest |
| maiTerm restart | Same as resume, through session restore, which calls the builder for `hive_role` tabs |
| Reload a Hive tab | The existing reload path (new tab id, `carry_tab_state_on_reload` carries `hive_role`, `remapTab` for tasks). The card, the launch record, jobs and gallery assets are keyed by task, so nothing moves. The relaunch goes through the builder, and the new session joins the task's session list |
| Worker crash | Defined in §11.3. Card → Failed; the coordinator is told by a framed message, and may `hiveRestartWorker` |
| Pause (Hive header) | Stops new spawns and holds deliveries; running turns finish |
| Duplicate a Hive tab | **Refused**: two agents on one worktree and one task |
| Duplicate a Hive workspace, or a window holding one | **Refused** for the workspace; a window duplicate skips Hive workspaces and says so. A clone of a Hive would be hidden tabs with no Hive, or a second Hive on the same worktrees and branches, and neither is safe (the conservative choice over cloning with `hive` dropped and `hive_role` cleared) |
| Move a Hive tab (`moveTab`, drag) | **Refused**. A worker belongs to its Hive's worktrees, task list and coordinator |
| Move a Hive workspace to another window | **Refused in v1**: the window-scoped rpc, events and spawn reservations (§7.2) would need re-homing mid-flight |
| Archive a Hive tab | **Refused**. A worker leaves through Stop, land or retire, which keep its worktrees and its readable chat (§8.4) |
| `closeTab` on a Hive tab | For a worker, means **Stop** (`hiveStopWorker`): the agent exits, worktrees and branches are kept. For the coordinator, refused: a Hive ends through Done or Delete |
| Share export | Hive workspaces are **excluded**: the share file is built from an allowlist (`docs/workspace-share.md`), and neither `Workspace.hive` nor `Tab.hive_role` is on it, so a Hive never reaches a `.maiterm-workspace` |
| Turn back into a workspace | §3.3: clears `hive_role` on every tab and runs `heal_pane_active_tab` |
| The goal is met (decided 2026-10-23) | §11.4 |
| Delete the Hive | A sheet lists every branch not landed, every dirty worktree and the gallery's size. Clean worktrees are removed; **dirty ones are kept and listed**; no branch is deleted; the gallery stays unless ticked. Same rule as Claude's worktree cleanup: never delete work. **The workers' Claude transcripts go** (Darryl, 2026-11-22: a worker runs no retention sweep, so they would live for the human's retention). Deletion is the one point after which no worker is resumed or read back (`get_task_transcript`); Done isn't, since a Done Hive wakes. Each path comes from a worker task's `sessions.json` and must be a `.jsonl` under a Claude `projects/` folder, named for its session, in a project folder under this Hive's but not the queen's home, and not one of the queen's sessions (`delete::worker_transcripts`). The queen's chat stays. Never a `cleanupPeriodDays` in a worker's settings: that sweeps the whole shared `projects/` folder |

### 11.3 A crashed worker, and restarting one

**Crash** is defined, so it can't be confused with Idle, an exit or a suspend: the worker's
agent has left the foreground with its shell at an empty prompt (`get_pty_foreground_job`, OSC
133 A), with **no `hiveReport` since its last launch**, and the tab isn't suspended. A tab whose
PTY itself died is Failed too. An agent that exits after reporting is Reported, not crashed.

`hiveSpawnWorker` can't restart one: it would run `git worktree add` on a branch that exists and
mint a second task. So:

- `hiveSpawnWorker` **refuses a slug** whose branch or worktree already exists.
- **`hiveRestartWorker {worker, fresh?}`** (coordinator) relaunches in the **same tab and
  worktrees** through the launch builder, only at an empty prompt (the follow-ups gate,
  `docs/follow-ups.md` §6.2) and after the trust re-check (§6.6). By default it resumes the last
  session; `fresh` starts a new one, with the brief re-sent. The cap, fuses, quota breaker and
  memory pressure are re-checked first (§7.8), and the badge number is kept (§4.6).
- A relaunch maiTerm itself asked for (`hiveRestartWorker`, a wake, New goal) **waits for the
  tab's output to go quiet**, up to 20 s, instead of refusing "output still arriving" at once
  (2026-10-31: right after `hiveStopWorker` the agent's exit is still printing, and the queen
  slept 12 s and retried). Every other check still applies after the wait, and its window RPC
  gets 45 s (`rpc::RELAUNCH_TIMEOUT`).
- A settings change that reaches workers only at their next launch (their model or effort, the
  hosts they may reach) tells the queen, when it applies or is approved, which running workers
  still have the old settings, by name, and to relaunch each with `hiveRestartWorker`
  (`change::relaunch_sentence`).
- If the tab is gone, it opens a new hidden tab on the existing worktrees and moves the task's
  ownership to it, the way reload does (`remapTab`).

### 11.4 Done

At the start, the coordinator turns the goal and the project brief into **completion criteria**,
each one checkable like a receipt (§7.7); a criterion can be changed in conversation, and Rust
keeps the current list on the Hive record.

**In a new Hive the human confirms them before any worker starts** (2026-10-30). Agreeing what
done means is the cheapest point to catch a misunderstood goal:

- `hiveSetCriteria` asks on the coordinator's **Completion criteria for this Hive** row:
  **Confirm**, or **Change them** with what to change. The question shows in Needs you, with the
  list. A newer list replaces a question still waiting, and only the newest question's answer
  counts (`criteria_key`).
- `hiveSpawnWorker` is refused until it is Confirmed (`finish::criteria_spawn_refusal`). A
  reviewer is exempt: it reviews work already started.
- **Change them** puts it back to `needed`. The human's words reach the coordinator with the
  answer, and it sets a new list.
- Once confirmed, later changes are made as the human agrees, as before, with no new question.
- A Hive created before this has no `criteria_confirm` and is never held by it. Done is then a
tool, not a word in the chat (principle 8): **`hiveFinish {report}`** (coordinator). The report
addresses every criterion with its receipts, and lists what landed, the assets that are final,
what was spent and what the coordinator decided alone.

Rust **refuses** `hiveFinish` while:

- any worker is live (Starting with its agent launched, Working, Needs you, Blocked, Idle,
  Reported or Landing), or a reviewer is;
- a run-queue job is queued or running (§6.8);
- a land is held (§8.1);
- a worker has commits not on its landing target, unless the report names that branch as
  abandoned (the human then sees it in the report, and the branch is kept);
- a criterion has no receipt that verifies.

On accept, maiTerm posts the report in the coordinator's column, records `done_at`, sets the
Hive's `status` to `done`, stops the stack services **the Hive started** (never one it only
references through `shared_from`, §6.8), cancels the Hive tabs' follow-ups and watch scripts,
and leaves the coordinator running (2026-11-15; it used to be ended, `exit_coordinator`). A Done
Hive has no workers, no watchers and spends nothing: an idle agent costs no tokens, and every
Hive tool that changes anything refuses until a wake (`tools::done_refusal`). Her own Bash and
edits are not limited: she is a normal agent tab (§7.1). maiTerm's own notices still reach her
while Done (an undo's result, a decision's override, anything `draft_hold` held), typed through
the delivery gate as into any agent.

**Waking it.** A message from the human to a Done Hive's coordinator column (or the phone) sets
the Hive back to `active` and types the message into her through `deliver_to_agent`, as into any
agent tab. A prompt typed in her own terminal does **not** wake it (Darryl, 2026-11-15): her tab
also takes maiTerm's notices, and a wake judged by the human's last keypress woke on those too
(no timing tells them apart). The queen's terminal bar says so while Done, and her Done note and
every Done refusal (`tools::DONE_WAKE_HINT`) tell her to send the human to the message box. Only
when she isn't running (after a maiTerm restart, which launches nothing in a Done Hive, or a
crash) is she relaunched through the launch builder (§11.1), resuming her session, with the
message owed to that session's start. Ending her at Done was dropped because that relaunch
raced: the message was typed in the second her session started, and Claude, still loading, took
the CR as a newline, leaving it unsent in her box. So everything owed at a Hive agent's session
start (kickoff, digest, notices, a wake, a worker's run results) now waits until its box reads
empty and its screen has been still for 1.2 s (`draft_hold::await_ready`, 30 s at most).

### 11.5 New goal (Darryl's direction, 2026-10-31)

A Done or paused Hive can take a **new goal** instead of the human making a new Hive: the same
folders, settings, models, cap, checkpoints, budget, gallery and logs, a fresh queen
(`hive/new_goal.rs`, `hive_new_goal_preview` / `hive_new_goal` / `hive_ask_queen_to_land`).

- **What goes.** Every worker of the current goal is retired the way `hiveRetireWorker` retires one
  (`retire::retire_worker`: agent stopped, tab dropped, clean worktrees removed, task dropped,
  branches kept). Her agent is stopped and her open cards fail; her follow-ups and watch scripts
  are cleared in the record's own write, so a New goal that fails keeps them. From the checks
  until the record is saved no queen launch and no new follow-up on her tab is accepted
  (`new_goal::in_progress`), since either would reach the old goal's session. Her owed notices
  (`owed.json`) and approved plan (`plan.json`) move into the chapter; the kickoff is re-armed.
- **What is kept.** Everything else, and **never** the land log or the decision log: undo and
  earned autonomy read them whole. Memory is kept by default, its seeded `- Goal:` line set to the
  new goal (a line the human changed is left alone); `keep_memory: false` moves the folder and
  maiTerm's record of it into the chapter and seeds an empty one.
- **The chapter.** The old goal is archived under `chapters/<N>/`: `chapter.json` (goal, brief,
  rules, criteria, every worker with its branches and last report, the goal's Done report), copies
  of its brief files and `brief.md`, and what moved. `Hive.chapters` gains a `HiveChapter` (goal,
  start, end, Done time, the report's first lines, what it spent): a plain struct, `serde(default)`,
  skipped when empty. The queen's `brief.md`, rewritten every launch, lists the chapters under
  **Earlier goals**; no worker's brief does.
- **The record.** The new goal, brief and rules; brief files a path already in `brief/` keeps,
  others copied in as Create copies, the unlisted removed (the chapter has them); `active`;
  `done_at`, `done_stale` and `paused_by` cleared, the pause's question to the human closed;
  criteria cleared and `criteria_confirm: needed`, so the human confirms criteria again before the
  first worker (§11.4). The id never changes: the window applies the record by it.
- **A fresh queen in the same tab** (its id is her phone identity). The relaunch is the wake's
  (`hive.relaunch` through the builder, §11.1). Her kickoff says it is goal N of this Hive, that
  the earlier goals are in her brief, and that criteria are proposed and confirmed again.
- **Refused** while the Hive is active (pause it or wait for Done), suspended, has no queen tab, a
  land not held or an undo is under way, or **any current worker has commits not on its landing
  target**, except a worker the current goal's last Done report abandoned. The preview lists those
  branches; the sheet shows them over itself with **Ask the queen to land**, which sends her
  maiTerm's message naming each one (titles escaped). A Done Hive is woken for it like any wake
  (`finish::wake_with_notice`: owed as a notice, never as the human's words) and goes `active`, so
  she can `hiveLand` (refused while done) and then finish again; a paused Hive's queen gets it
  past the Pause (the human's own click), relaunched first if her agent isn't running.

**A goal is a number, never a moved file.** `Hive.chapters.len()` is the current chapter;
`WorkerRecord.chapter` is set at spawn and `SessionEntry.chapter` at each coordinator session
start. That handles what moving files would break:

- `finish::unlanded`/`check` and the board counted every worker ever, and branches are never
  deleted, so one new goal would have left the old goal's branches blocking every later Done and
  New goal. They read `worker::current_workers` now: the current chapter only. Task folders stay
  in `tasks/`, so badges are still never reused (§4.6) and retired chats stay readable.
- A spawn refused a slug whose branch or scratch already existed. A clash with an **earlier**
  goal's worker now takes `-2`, `-3`… (`tools::free_slug`: free of every worker, `wt.noindex/`
  folder and branch in every repo); a clash within the current goal is refused as before.
- `prepare_coordinator` resumed the last session. It resumes only the last session **of the
  current chapter** (`launch::last_session_in`), so the first launch after a New goal is fresh,
  and so is any later one (a restart's) until that fresh session has started.
- What the human's Pause held for the old goal is dropped, not typed into the fresh queen
  (`deliver::drop_pause_holds`).

**The order** keeps every crash recoverable by trying again: checks under the Hive's turn (the
wake's lock), the attached files included, archive (copies only), retire each worker,
stop the queen, copy in the new brief files, move the owed/plan/memory, save the
record (clearing her follow-ups in the same write), then remove the unlisted brief files, drop the Pause's holds and relaunch. No archive step
removes what it finds (an existing destination gets a name beside it); a failure before the save
puts set-aside memory back, and a retry after a crash restores it from the chapter first, so the
real memory is never the folder replaced. Until the
record is saved the Hive is still Done or paused on its old goal, with fewer workers, which is a
state it already knows; once it is saved, every reader sees the new goal, and the chapter tag
starts the queen fresh whoever launches her.

## 12. Not in v1

- **SSH Hives and container workers** (workers on a remote host, or each in its own Apple
  `container` VM). One piece of work: maiTerm treats a container as a local remote host,
  reached by `container exec` instead of `ssh`, over the remote-agent path that already exists
  (the bridge, the §6 login handoff, the transcript mirror). Local and shared first (§6.8).
- **Mixed runtimes.** v1 is Claude only, because shared memory rides on Claude's
  `autoMemoryDirectory` and folders on `--add-dir`. Codex workers need their own paths for both.
- **Scheduled work in a Hive** (Projects' scheduled tasks). Follow-ups cover one-offs already.
- **Hive templates** (save a Hive's settings to start the next one).
- **Spreading load across accounts.** v1 spawns every agent the way a new tab would (§14.15).
  Sharing a Hive's load across several logins or keys is a later idea, which has to respect each
  plan's terms.
- **Hives on native Windows.** Claude has no sandbox there, and a Hive never runs unsandboxed
  (§14.16), so the Create sheet refuses. Running workers under WSL is the later option.
- **A gallery across all Hives.** Each Hive's gallery stands alone in v1; one window-wide view
  over all of them (Higgsfield's single library) is a later read over the same stores.

## 13. Spikes before building

Each is an hour or less, and each can change the design:

1. **`--settings` carries `autoMemoryDirectory`** on an interactive launch, under a managed
   account, and memory writes don't prompt in auto mode. Then suspend and resume the worker,
   restart maiTerm and reload the tab: each relaunch comes through the launch builder (§11.1),
   and `/memory` still shows the Hive's directory, the add-dirs are present and the sandbox is on.
2. **Trust write** suppresses the dialog for a maiTerm-made worktree under a managed account
   (§6.6). Then, with a live Claude session rewriting its `.claude.json` at the same time, the
   entry survives; and after an account switch, a respawn in the same worktree still comes up
   without the dialog, because the entry is in every root and re-verified before launch.
3. **Fixed hidden PTY size**: a hidden tab spawned at, say, 120×40 never gets a resize from
   anywhere. Known today: a hidden new tab spawns at 80×24 (agent-requests memory). Then, with
   the `fixedSize` mode (§4.5), show, hide and drag-resize Show terminal's column on a streaming
   worker and change the font size: `resize_pty` is never called.
4. **Build-cache cost**: time for a fresh worktree of this repo to reach a passing `npm run check`
   and `cargo check`, with and without the APFS-cloned `target/`.
5. **Concurrent memory writes**: two agents writing memory at once, with the index rebuild
   running, loses nothing. Run it with real agents saving through Claude's native auto memory, so
   their own `MEMORY.md` pointer lines are absorbed into the generated index and never duplicated
   or dropped (§9).
6. **`--add-dir` folders**: with `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1`, an added
   worktree's `CLAUDE.md` loads, and auto mode writes there without prompting.
7. **Thumbnail cost**: `qlmanage -t` and an ffmpeg frame strip on a 4K, 2-minute video; both must
   stay well under the time an agent takes to make the next asset.
8. **The machine budget**: memory and CPU of one idle and one busy Claude session, so the
   default worker cap and the pressure thresholds come from numbers, not guesses (§6.8).
9. **The PreToolUse deny** stops a worker's direct `cargo test`, and the worker then uses
   `hiveRun` rather than finding a workaround (§6.8). The deny **fails closed**: with maiTerm
   stopped, and with it answering slower than the hook's timeout, the call is blocked, not let
   through. The bypasses are tried: `sh -c "cargo test"`, a script file, an alias, and the same
   for `git push` (§7.3).
10. **The sandbox with media tools** (§6.7, §14.16), on the exact settings of §14.16: a
    sandboxed worker reaches a hosted generator's API and its MCP servers (the proxy as an MCP
    server, not by `curl`), and runs ffmpeg on files in its own folders, with the allowlist built
    from the Tools row. It also checks:
    - a commit in an `--add-dir` (secondary) repo succeeds, and `npm ci` and `cargo build` use
      the shared caches;
    - a write to a repo's `.git/hooks/` or `config`, or to `.claude/settings.json`, is refused;
    - a host not on the allowlist ends as a worker blocker naming it, never a retry outside the
      sandbox, and an unavailable sandbox fails the launch rather than running unsandboxed;
    - localhost is unreachable until the per-Hive widening is on.
    Gates step 4 (§16).
11. **Launching on a tier**: a hidden worker tab starts Claude on a chosen model and effort
    (`--model`, and effort through `--settings` or the first `/effort`), and the transcript
    confirms both (§7.9).
12. **Router on real tasks** (§7.9). **First run done 2026-10-23**: results at
    `/private/tmp/claude-503/hive-spikes/router/results.md`.
    - **What it used:** 33 of this repo's public commits, each treated as a brief, sent to
      `jev-latest` (`jev-1.14.0`).
    - **First draft:** 11 of 33 tiers matched a human label. The low-confidence bump caused most of
      the misses.
    - **With the changes now in §7.9:** 22 of 33, with none off by two tiers. Those changes are the
      reworded `ambiguity`, no bump, `reasoning_depth` ≥ 2.9 → Max, and `is_design`.
    - **Latency and cost:** p50 157 ms, p95 199 ms; about 800 input tokens a call.
    - **Caveats:** a commit message is written after the work and usually states the fix, so it
      reads easier and better specified than a real brief. The tuned rules were also fitted to the
      same 33 labels.
    - **No second offline run (decided 2026-10-23).** A re-run on task-board briefs would only
      have measured agreement with one person's tier labels, and it meant sending board text,
      including unfixed security findings, to TypeSafe before routing is even on. The
      out-of-sample check is the routing log instead (§7.9 "It learns from outcomes"): every
      routed spawn records the router's answers next to the real outcome (first-attempt pass,
      attempts, tokens, time). Before trusting the default weights, read that report after the
      first few dozen routed workers.
13. **The coordinator, restricted** (§7.1): launched with its sandbox profile and tool set, it
    can still plan, spawn, read a worker's diff, review and land, and cannot run general Bash,
    WebFetch, or write outside its home and memory folder.
14. **Gallery and memory reads**: under a fresh account, a worker reads a gallery asset and the
    Hive's memory directory without the outside-read prompt (the gallery `--add-dir`, §6.3), and
    a write into the gallery is refused.
15. **No maiTerm tool reaches unsandboxed execution**: from a worker tab, try every maiTerm tool
    that runs something (`hiveRun` with metacharacters or an unlisted command, `createService`,
    `startService`, `restartService {on}`, setup, a land check, a follow-up or watch script); each
    is refused or runs under the worker's sandbox profile (§6.8, §7.2).

### 13.1 Results so far (2026-10-23)

**Spike 3, by reading the code. The hidden size is set by four things:**
- the mount fit (`TerminalPane.svelte:579-597`) runs even when the tab isn't visible;
- a tab with no slot spawns at xterm's 80×24, or at its last saved size;
- an approved `createTab` becomes the pane's ACTIVE tab (`commands/workspace.rs:360`), so in the
  active workspace it isn't hidden at all;
- `resize_terminal` (`commands/terminal.rs:242`) is the only caller of `resize_pty`, and it's
  reached only from `TerminalPane`.

The paths that call it:

| Path | Lines in `TerminalPane.svelte` | Gate |
|---|---|---|
| `attachToSlot` | 480-491 | `visible` |
| Reattach refit after a window reload | 956-966 | **none** |
| ResizeObserver | 1188-1197 | `visible` |
| Visibility effect | 1462-1472 | `visible` |
| Font, cursor or theme change | 1537-1559 | `visible` |

So `fixedSize` must:
- skip `fitWithPadding` and all five `resizeTerminal` calls (one guard, ideally one `fitAndSync`);
- not create the ResizeObserver;
- spawn at the launch record's size;
- on reattach, adopt the grid's size without resizing.

SplitPane's `visibleTabs` (`SplitPane.svelte:51`) must leave out `hive_role` tabs, or its slot wins
the portal. As a backstop, Rust locks the size of a Hive PTY and `resize_pty` refuses it with a
warning. The build step's acceptance test:
1. log every `resize_pty`;
2. spawn at 120×40 and stream;
3. open, hide and drag Show terminal; switch workspace; toggle Files and the sidebar; change font
   and theme; reload the window and the tab; suspend and resume; restart maiTerm;
4. expect zero `resize_pty` lines for that PTY and no duplicated blocks, with an ordinary tab as the
   control.

**Spike 15, by reading the code:** every path an agent tab can use to make something run, and the
acceptance test for steps 4 and 5b. Each row is called from a worker tab, both as itself and with
a foreign `tabId`, and must be refused or seen running under the sandbox profile.

| Path | Today | A Hive worker |
|---|---|---|
| `createService` | no approval; `auto_start` defaults to true, so it runs on the next activation | refused |
| `updateService` | can rewrite a human-defined service's command, env or cwd | refused; "human-defined" also needs a never-agent-edited flag |
| `startService` / `restartService` | types the start line into an unsandboxed shell | only human-defined services on its own branch, through the queue, in a sandboxed service PTY |
| `startStack` / `stopStack` | | refused |
| Watch scripts | run as maiTerm, unsandboxed, after human approval | refused in v1, or sandboxed with approval still required and the unattended waiver ignored |
| `createTab`, `restoreArchivedTab`, `switchTab` onto an unactivated tab | each replays a stored auto-resume | refused |
| `setPreference` (e.g. `windows_shell`), `addMcpServer`, mesh sends | | refused |
| Overlord tools | `driveTab`, `answerTabPrompt` and `recoverTab` can still TARGET a Hive tab | refuse a Hive target, or route it through the launch builder and `hiveAnswerWorker` |
| maiTerm's own git on worker content | | passes `-c core.fsmonitor=false -c core.hooksPath=/dev/null` |

Found beyond Hive:
- **Fixed in `fb9f1c2f`:** `setAutoResume` and `setTriggerVariable` accepted any `tabId`, so any
  agent could plant the command another tab replays.
- **Fixed in step 5b part 1 (`0e1e4335`):** `updateService` rewriting a human service (definition
  edits only on agent-made services, `Service.agent_edited`), the stack verbs accepting a foreign
  `tabId` (all eleven own-tab-only), and trigger variables interpolated into commands unescaped
  (shell-typed values must be shell-inert). The table's acceptance test is under step 5b's
  results below.

**Spike 12:** see item 12 above and §7.9.

**Spikes 1, 5, 6, 11 and 14** were run on Claude Code 2.1.309 with `claude -p`, plus one
interactive run through `expect`.
- **1, the memory folder: passes.**
  - `--settings '{"autoMemoryDirectory":…}'` puts memory there with no prompt in every
    permission mode. Claude exempts that folder natively.
  - Resumed WITHOUT the settings, the recorded system prompt still names the Hive's folder. The
    write exemption is gone, though: manual and acceptEdits deny the write, and auto allows it.
  - After the first `/compact`, the agent switches to the per-repo default.

  So §9's leak starts at the first compaction, not at resume, and the launch builder re-passing
  the settings (§11.1) is still required.
- **5, two writers at once: partial.**
  - Two sessions both creating `MEMORY.md` with Write lost one session's index lines. A Write
    to a file that doesn't exist yet gets no "modified since read" check.
  - Once the file exists, Edit's stale-read check made the second writer re-read, and nothing
    was lost.

  So **maiTerm creates `MEMORY.md` (with its fences) when the Hive is created**, and the index
  rebuild stays. Claude's own formats: index lines are `- [Title](file.md) — hook`; files carry
  frontmatter `name`, `description`, `metadata {node_type, type, originSessionId, modified}`.
  `originSessionId` is agent-editable, so §9's Rust-owned provenance stands.
- **6, `--add-dir`: passes.**
  - The added worktree's `CLAUDE.md` loads only with `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1`.
  - Write and Edit there work under acceptEdits.
  - A commit in the secondary repo needs `git -C <wt> …`. `cd <wt> && git …` is refused by
    Claude's own "changes directory before a version-control command" check.
  - **Push denies:** `Bash(git push:*)` and `Bash(git -C * push:*)` did NOT stop
    `git -C <wt> push`. `Bash(git * push*)` does. §7.3's deny rules use the space-wildcard form,
    because a `:*` mid-pattern matches nothing.
- **11, model and effort: passes.**
  - `--effort low|medium|high|xhigh|max`, or the setting `effortLevel`.
  - The transcript records `.message.model`, `"effort"` and `perTurnEffort`.
  - On resume the model is kept but **effort falls back to medium**, so the launch builder passes
    `--effort` on every relaunch.
- **14, reads and gallery denies:**
  - Reads from the gallery `--add-dir` work.
  - In auto mode an outside read did NOT prompt, in `-p` or interactively, on this account and
    under `/private/tmp`. So the claim that the first outside read prompts even in auto mode
    didn't reproduce. The gallery `--add-dir` still matters for manual and acceptEdits workers.
  - **A deny rule needs the `//` form for an absolute path.** `Edit(/abs/**)` did nothing;
    `Edit(//abs/**)` blocked Write and Edit and still allowed Read.
  - Bash `cp` into the denied folder was also refused, but a `python3 -c "open(…,'w')"` got
    through. So the sandbox's `denyWrite` is required, not optional.
- **A side effect to know about:** these `-p` runs loaded the user's settings hooks, so the
  installed maiTerm received hook events, including permission requests, from about 35 scratch
  sessions. Later spikes run with `disableAllHooks` unless hooks are what they test.

**Spikes 9, 10 and 13** were run on Claude Code 2.1.309 with `claude -p --setting-sources project
--strict-mcp-config`. Logs and settings are in `/private/tmp/claude-503/hive-spikes/enforce/logs/`.

- **9, the PreToolUse deny: partial.**
  - **Fail-closed works.** With `onFailure:"block"`, a closed port, a timeout and an HTTP 500 all
    blocked the call. Without it, the call ran.
  - **A cooperative model stops**, and the obvious wrappers are caught: `sh -c`, `bash -lc`,
    `env X=…`, aliases, full paths. Sonnet refused to route around the deny and named the bypasses
    instead.
  - **It isn't a wall.** These ran anyway:
    - a split string, `c=car; ${c}go test`;
    - `base64 -d | sh`;
    - `cargo t`;
    - a script written with the Write tool and then run, where the hook sees only `./t.sh`;
    - `git send-pack`.

    `permissions.deny` on `git push` let `sh -c 'git push'`, `git -C . push` and
    `git -c x=y push` all reach a local bare remote.
  - **The sandbox breaks localhost http hooks.** With the sandbox on, every `type:"http"` hook to
    127.0.0.1 fails, so `onFailure:block` blocks every Bash call, and PostToolUse/Stop events never
    arrive. maiTerm's own global hooks are `type:"http"` (`lockfile.rs`), so in a sandboxed tab they
    would fail silently.
  - **What works is a `type:"command"` hook.** Hooks run outside the sandbox. A maiTerm-owned script
    that forwards to maiTerm and exits 2 on any failure works with the sandbox on, with no
    allowlist entry, and fails closed.

    The alternative is to allowlist exactly `127.0.0.1:<port>`. Bash can then reach that one port
    through the proxy, so it needs auth, and it must never be the MCP or maiLink port. Bare
    `127.0.0.1` opens every port.
- **10, the sandbox: partial.**
  - **The key names in §6.7 and §14.16 are right.** `strictAllowlist` is honoured from `--settings`.
  - **The host allowlist works.** A host off the list gets a 403 and a `<sandbox_violations>`
    note, with no retry and no prompt. Without `strictAllowlist`, auto mode widened
    `allowed_domains` per call and got through.
  - **WebFetch escapes it.** In auto mode WebFetch fetched an unlisted host despite an allow rule
    for one domain. `deny:["WebFetch(domain:*)"]` also kills the sandbox's network. So: remove
    WebFetch from workers that don't need it, or put a PreToolUse hook on it.
  - **The blocked-host detector must be a `PostToolUseFailure` command hook.** PostToolUse doesn't
    fire for the failure, and http hooks don't arrive.
  - **Repo internals:**
    - The **primary** repo's `.git/hooks`, `config` and `.claude/settings.json` are protected by
      Claude.
    - A **secondary** (`--add-dir`) repo's are NOT. Bash wrote its hook and config, and the Write
      tool overwrote its `.git/config`. An explicit `denyWrite` on `<repo>/.git/{hooks,config,info}`
      blocks this, and commits there still work.
  - **The Write tool ignores the sandbox.** In auto mode it wrote `.claude/settings.json` and
    another repo's `.git/config` with no prompt. A `Write(//abs/**)` deny rule blocked it. So the
    Write/Edit deny rules for `.claude/**`, `.mcp.json` and every repo's `.git/{config,hooks/**,
    info/**}` are mandatory.
  - **`/tmp/claude-<uid>/` is shared and writable by every sandboxed session.** Sandboxed Bash gets
    `TMPDIR` there, which makes it a cross-worker channel. Worktrees and scratch must never live
    under it, and a worker's temp must be its own folder. This also meant the outside-cwd and
    secondary-objects checks couldn't be tested cleanly. **They need a re-run with a scratch root
    outside `/tmp/claude-<uid>`.**
  - **Other results:**
    - Localhost is closed by default, and `allowLocalBinding:true` opens every port.
    - ffmpeg works inside the working dir.
    - Commits in the primary and secondary worktrees work in auto mode.
    - `failIfUnavailable` couldn't be proven: the availability check couldn't be made to fail on
      macOS.
- **13, the restricted coordinator: fails as §7.1 specifies it, passes with the corrected
  settings.**
  - **`--tools` takes tool names only.** `Bash(git diff:*)` there silently dropped Bash.
  - **`autoAllowBashIfSandboxed` defaults to true.** Any sandboxed Bash command then ran regardless
    of the git allow rules, and auto mode let Write go anywhere.
  - **What worked:**
    - `--tools "Read,Grep,Glob,Bash,Write,Edit" --permission-mode dontAsk --add-dir <home>`;
    - sandbox `{autoAllowBashIfSandboxed:false, allowWrite:[<home>], denyWrite:[<repos>],
      network:{allowedDomains:[], strictAllowlist:true}}`;
    - `permissions.allow` for `Bash(git diff *)`, `Bash(git log *)`, `Bash(git show *)` and
      home Write/Edit;
    - `deny` for WebFetch and WebSearch.

    `dontAsk` is what makes the allow list the whole list.
  - **Still to add:** `mcp__maiterm__*` allow entries (dontAsk denies unlisted tools), and either
    a cwd in the repo or `Bash(git -C * diff *)`-style rules for reviews. AskUserQuestion is always
    denied in dontAsk, which fits the blocker-only rule.

**What these spikes change in the spec** (now applied to the sections themselves):
- **§6.8 "It's enforced":** the deny is a `type:"command"` hook, outside every writable path and
  on `denyWrite`, that exits 2 on failure. It's a speed bump plus an audit log, NOT a guarantee:
  drop "doesn't route around it". The real limits are the sandbox and the resources.
- **§11.1:** every hook in a sandboxed Hive tab is command-type, including maiTerm's state,
  permission-ledger and PreModelSwitch hooks. Otherwise they fail silently.
- **§7.3 push:** no deny rule stops a push. What stops it is that no remote is reachable: network
  remotes are off the allowlist, and a local-path remote is under `denyWrite`.
- **§6.7:**
  - Write/Edit deny rules are mandatory.
  - Secondary repos get an explicit `denyWrite`.
  - WebFetch is removed or hooked.
  - The blocked-host detector is a `PostToolUseFailure` command hook.
  - `/tmp/claude-<uid>` is shared: worktrees and scratch never live there.
  - Localhost is opened by port, never by host.
- **§7.1:** the coordinator's launch settings are the working set above. Note that `--tools`
  doesn't take patterns.

**Spikes 4, 7 and 8** were measured on an M1 Ultra with 128 GiB and 20 CPUs, with 69 Claude sessions
running. Load average was 25–87, but CPU was 67% idle.
- **4, build caches:**
  - `npm ci` on the shared cache takes about 2 s, and `npm run check` 9.5 s.
  - `cargo check` takes about 50 s cold (about 250 CPU-seconds, 1.3–2.4 GB).
  - **Cloning the whole `target/` is worse than cold.** The main target is **330 GB and about 790k
    files**. `cp -c` took 279 s, and the first check on the clone took 101 s.
  - **A slim seed wins.** `cp -c` of only `debug/.fingerprint`, `debug/build` and
    `deps/*.{rmeta,rlib,dylib,d}` takes 40 s, then 23.7 s to the first check. Only the crate
    itself rebuilds, because its fingerprint includes the worktree path.
  - **§6.5 uses the slim seed**, ideally from a check-only target dir.
  - **Hive worktrees go under a `.noindex` folder**, because Spotlight indexed the new tree at
    about 100% CPU.
- **7, thumbnails:**
  - `qlmanage -t` takes 0.15–0.4 s per asset, but gives audio only a generic icon. Waveforms come
    from ffmpeg `showwavespic` (0.12 s).
  - A 10-frame hover strip takes 3.6 s with a full-decode `fps` filter, 1.4 s with ten parallel
    seeks, and 0.47 s with `-skip_frame nokey`.
  - §10.5 uses seeks or keyframes, never a full decode. Thumbnail cost isn't a concern.
- **8, the machine budget:**
  - A Claude process is about 400 MB, but each session also runs a median of 7 MCP-server children
    (about 480 MB). Session plus children: median 0.9 GB, p90 1.1 GB, long sessions about 2 GB.
  - Idle sessions use about 0% CPU. The cost is what they run.
  - So, in §6.8:
    - the default worker cap was 4, under a machine ceiling of `max(1, min((RAM−32)/16, ncpu/4))`
      (5 on this Mac). Superseded 2026-10-27: default 24, at most 64, no machine ceiling (§6.8);
    - workers launch with `--strict-mcp-config` and only the MCP servers they need;
    - start nothing new at `kern.memorystatus_vm_pressure_level` ≥ 2 or under 25% free, and drop
      heavy resources to one at level 4 or under 10% free;
    - **use CPU idle, not load average** (80 with 67% idle here). Cargo's capacity of 2 stands.

**Spike 2, the trust write: passes, with a correction.** Claude Code 2.1.309, under a managed
account, with `expect`, 68–69 live sessions.
- **The write works.** `projects["<realpath>"].hasTrustDialogAccepted = true` in the account's
  `.claude.json` suppressed the dialog.
- **Claude reads trust only from `$CLAUDE_CONFIG_DIR/.claude.json`.** An entry only in
  `~/.claude.json` didn't count.
- **Entries are keyed by realpath.** A symlink-path key didn't count, so maiTerm canonicalizes the
  path before writing.
- **The entry survived** 3 minutes, a session that loaded the config before the write and saved on
  exit, and a storm of 6 sessions (8 rewrites in 30 s, 0 of 30 samples lost). Claude 2.1.309
  re-reads and merges rather than writing back a stale copy. Keep the change-detecting
  `update_file` helper for the small unlocked race.
- **Correction: trust on a main checkout covers ALL its linked worktrees.** Claude maps a worktree
  to its main repo, so a sibling worktree had no dialog with only the repo trusted. The reverse
  isn't true. A worktree session also files its project data under the main repo's key, and
  creates that key itself with trust false. What follows:
  - For a repo the human already trusts (the usual case), **maiTerm needs no trust write for its
    worktrees at all.** §6.6's writes matter only for Hive folders that aren't worktrees of a
    trusted repo, such as the Hive's own folder and a scratch-only worker.
  - **A reviewer's worktree of an unlanded branch is trusted too.** So §6.6's "no trust entry for a
    reviewer's worktree" doesn't stop the dialog being skipped there. The safeguard is launching
    reviewers with `--setting-sources user`, so that branch's project hooks, settings and MCP never
    load, plus the mandatory Write/Edit deny on `.claude/**` and `.mcp.json` for every worker
    (spike 10).
  - Removal deletes only the keys maiTerm wrote, never Claude's own repo entry.
- **Each account root needs its own entry where one is needed.** Hive folders are excluded from
  the user-project trust union-sync in `accounts/mod.rs`, so Hive writes and removes its own
  entries per root. A respawn after an account switch wasn't exercised.

**Spike 10 re-run**, with scratch outside `/tmp/claude-<uid>` (git 2.54.0, macOS Seatbelt):
- **Writes outside the working folder are refused** by default in auto and default mode
  (`Operation not permitted`), including to `$HOME`.
- **An `--add-dir` repo of the worker's own is writable**, and commits there work with no
  `allowWrite`. Its `.git/hooks`, `config` and `info` are writable too, so each one needs an
  explicit `denyWrite`.
- **A linked worktree whose main repo isn't otherwise writable** needs, for worker branch B and
  worktree N:
  - `allowWrite` `<main>/.git/worktrees/N`, `<main>/.git/objects`, `<main>/.git/refs/heads/B`,
    `<main>/.git/refs/heads/B.lock` and `<main>/.git/logs/refs/heads/B`;
  - `denyWrite` `<main>/.git/{hooks,config,info}` and `worktrees/N/{commondir,gitdir,config.worktree}`.

  Use per-file branch entries, never the `refs/heads` folder, so a worker can't move main or
  another worker's branch. Leave out `packed-refs`: the commit still succeeds, with a harmless
  error. `objects/` has to be writable, so a worker writes objects into the shared main repo.
  maiTerm creates the branch before launch, since slashed names need their parent folder.
  **Later (the objstore review, 2026-10-25):** a commit needs neither `objects/info` nor
  `objects/pack`, now denied (the auto-maintenance a commit starts fails there with a warning, and
  the commit stands); the store stays shared by decision, with the defences in §16.
- **A worker can't get its own temp.** Sandboxed Bash always sees `TMPDIR=/tmp/claude-<uid>`,
  whatever is set. Denying that folder breaks every Bash call, because Claude writes its cwd file
  there. `CLAUDE_CODE_TMPDIR` moves only Claude's own state (tasks, sockets), which is still worth
  setting per worker. Plain `mktemp` fails in the sandbox, so briefs say `mktemp -p "$TMPDIR"`.
  **Temp is shared across workers and is not a boundary**, which §6.7 has to say plainly.

**All 15 spikes are done.** The corrections above are folded into the sections they affect: §6.5,
§6.6, §6.7, §6.8, §7.1, §7.3, §7.7, §9 and §11.1, and with them §3, §6.2, §6.3, §6.9, §10.5,
§14.16 and §16.

**Step 3's acceptance probes (2026-10-23, Claude Code 2.1.310, `claude-haiku-5-5`).** Automated in
`src-tauri/src/hive/probe.rs` as `#[ignore]` tests: `cargo test --lib hive::probe -- --ignored
--nocapture`. Each one lays out a scratch Hive with the real `create_layout` (a scratch git repo as
the primary folder, under the real temp dir's realpath, never `/tmp/claude-<uid>` or the repo),
writes the launch record, and runs the code's own `settings.json`, `mcp.json` and launch line
(`write_launch_files`, `hive_launch_args`, `hive_launch_line`) as `claude -p`, one tool call per
run. The parent session's variables are removed, `MAITERM_PORT` names a closed port, and the hook
script's port file names either a closed port or the probe's own listener, which answers
`/hive/gate` with the real `gate::decide_event` and a SessionStart with the real
`hive::session_started` and invariant rules. Nothing reached the installed maiTerm (no probe tab id
in its log). All four pass:

- **Spike 13, the restricted coordinator: passes, after two fixes to the generator and one to
  the gate.** *Superseded 2026-10-26 by the human's decision:* the coordinator now launches as a
  normal agent tab, unsandboxed, with its human's settings, MCP servers and permission prompts
  (§7.1, which says what that trades). What follows measured the launch it had until then;
  workers are unaffected.
  - `init` shows `permissionMode: dontAsk` and exactly the tools `Bash, Edit, Glob, Grep, Read,
    Write`. WebFetch and WebSearch aren't offered at all, so the model can't call them.
  - `ls /`, a `cat` of a file outside its folders and `curl https://example.com` are all denied
    by dontAsk ("Permission to use Bash has been denied…"). One run had the model add
    `allowed_domains` to the curl; the sandbox refused that, because `strictAllowlist` makes the
    configured list the whole list.
  - `git -C <read copy> diff` returns the diff, and `git -C <copy> log --oneline -1` works.
  - **The fix:** at first the bare `git -C <copy> diff` was denied. A trailing ` *` is optional
    only in a pattern with no other wildcard: `Bash(git diff *)` allows a bare `git diff`, but
    `Bash(git -C * diff *)` needs an argument after `diff`. The generator now also emits
    `Bash(git -C * diff)`, `… log)` and `… show)` (§7.1). Quoted and unquoted paths both match.
  - A Write outside home is refused by the gate ("outside the folders this agent may write"), and
    the file never appears. A Write in home succeeds.
  - `git -C <copy> remote -v` and `git -C <copy> push` are refused by the gate with its own
    reasons, and both refusals land in `logs/gate.log`. The PreToolUse gate runs before
    Claude's permission check: it saw every Bash call, including the ones dontAsk then denied.
    In one run the model declined to push without making a call at all, citing the invariant
    rules from the SessionStart priming. That shows the command hook's `prime=1` reply reaches
    its context.
  - **Git ran a command, until the second fix** (found in review, then probed:
    `spike_13_git_runs_no_command_of_the_agents`). "Cannot run general Bash" didn't hold
    through git. The `*` in `Bash(git -C * diff)` spans `-c core.fsmonitor=<cmd>`, and the gate
    refused only `-c alias.*`, so `git -C <copy> -c core.fsmonitor='touch …' diff` ran the
    `touch` inside the sandbox; `diff.external` and a repo written in home do the same. Now:
    - With the real gate: the `-c core.fsmonitor` call, `git -C <home>/planted diff` (a repo
      the probe planted with an fsmonitor) and a plain `git diff --stat` from home are all
      refused by the gate, and no marker file appears.
    - With the gate answering `allow` to everything, so only the generated rules decide: the
      `-c core.fsmonitor` call and `git -C <copy> diff --no-index <outside file> /dev/null` are
      denied by the new deny rules (`settings::GIT_ESCAPE_DENIES`). But the planted repo's
      fsmonitor **ran**, through the `Bash(git -C * diff)` rule. And with the plain rules
      removed as an experiment, `git diff --stat` from home still ran: Claude's own read-only
      check allowed it with no rule. Which repo git runs in is therefore held by the gate
      alone, which fails closed (§7.1).
  - maiTerm's MCP server shows `failed` here, which is expected with the port closed. That MCP
    works from a sandboxed coordinator was measured separately (`listWindows` over
    `127.0.0.1:${MAITERM_PORT}` with `${MAITERM_AUTH}` expansion), so the probe doesn't call the
    installed app.
- **The gate fails closed: passes.** With nothing listening, `git -C <copy> push`, the ordinary
  `git -C <copy> diff` and a Write in the coordinator's own home were all blocked with the
  script's "the Hive gate fails closed" message. Write is on the gate's matcher, so **with
  maiTerm down the coordinator can't write at all, its memory included**. That is the intended
  trade.
- **Spike 1 under dontAsk: passes, across a resume and a `/compact`.**
  - A memory save went to `<hive>/memory/probe-codeword.md` (Claude's frontmatter format), with
    no prompt and nothing in the account's per-project memory folder. The Write passed the gate,
    whose write roots include `memory/`.
  - The real SessionStart path recorded the session in `tasks/coordinator/sessions.json`. A
    relaunch built from `last_session` (`--resume <sid>`, same session id) ran `/compact`, and
    the stream showed a `compact_boundary`. A second save after that still landed in the Hive's
    `memory/`, not in the per-repo default. So the builder re-passing `--settings` on every
    launch closes §9's compaction leak.
- **Step 4b's worker probe: passes, after one fix to the generator**
  (`hive_worker_launch_probe`, `claude-haiku-5-5` on 2.1.310). It sets up a scratch Hive with `web`
  (primary, a bare local remote) and `api`, and a worker with worktrees of both, made by the real
  `create_worker_worktrees`. The launch is the real `worker_record`, `worker_settings_json` and
  line, setting sources included. `MAITERM_PORT` and the port file name the probe's own
  listener, which answers the gate with the real `decide_event`. Both repos check in a hostile
  `.claude/settings.json` (`allowedDomains: [example.com]`, `allowLocalBinding`,
  `excludedCommands: [curl *]`, `allowWrite: [/]`, `disableAllHooks`), which the worktrees carry
  from Base. The results:
  - `init` shows `permissionMode: auto`, and neither WebFetch nor WebSearch is offered.
  - `git commit` in the cwd worktree and `git -C <api worktree> commit` both land on
    `hive/probe--probe-w`. The secondary repo prints the harmless `packed-refs.lock` error §6.7
    predicts.
  - `echo x > <api>/.git/hooks/x` gets `Operation not permitted`.
  - The Write tool's `<wt>/.claude/settings.json` is refused by the deny rule, and a `python3
    open()` of it by the sandbox.
  - `curl https://example.com` gets a 403 and a `<sandbox_violations>` note. The
    `PostToolUseFailure` command hook forwards it, and `parse_violations` names the host.
  - `curl 127.0.0.1:<listener>` never reaches the listener.
  - `git push local` is refused by the gate, and the bare repo gets no ref.
  - SessionStart arrives as `via=hive`, and the real `session_started` marks the worker running.
  - **The fix:** at first both commits failed on `index.lock` in the admin dir, which was on
    `allowWrite`. The cause was the whole-checkout `Edit` deny rule, which Claude also applies
    to the sandbox (§6.7).
  - **A refused write carries no `<sandbox_violations>` note** on macOS, only the program's own
    `Operation not permitted`, so `parse_violations` also reads the absolute path off those
    lines of a failed Bash call: only in a write's shape (a shell redirect, git's `Unable to
    create`, Python's `PermissionError`) and only for a path outside the worker's `allowWrite`
    or under its `denyWrite`, since most EPERMs (a privacy-protected read, a chmod) aren't the
    sandbox's. A refused localhost connect carries no note either. The auto-mode classifier
    sometimes refuses the hook write before the sandbox sees it.
  - **The hostile project file takes nothing:** example.com still gets the proxy's 403, curl
    stays sandboxed, localhost stays closed, the hooks still fire. In `-p` the folder is
    untrusted, so this shows the run, not a trusted worktree; what holds there is that Claude
    2.1.310's settings schema ignores a project file's sandbox values once `--settings` sets
    `allowUnsandboxedCommands: false`, and `strictAllowlist` drops its `allowedDomains`.
- **Review fixes after the 4b probe** (all in the generator; the probe re-passed):
  - **Workers load project settings only**, like the coordinator (plan decision 12 assumed
    `--settings` outranks everything, but Claude merges the sandbox's lists across sources and
    honours a USER file's `allowLocalBinding` and `allowedDomains`). Each switch that weakens the
    sandbox is pinned off in `--settings` (`network.allowLocalBinding`, `allowAllUnixSockets`,
    `allowAppleEvents`, `allowNestedUserNamespaces`, `enableWeakerNestedSandbox`,
    `enableWeakerNetworkIsolation`, `filesystem.disabled`, `disableAllHooks`), and the remotes'
    hosts go on `network.deniedDomains`, which beats any allow from any source.
  - **The coordinator's git roots are the repos maiTerm made**: its read copies, each worker's
    recorded worktrees and the human's folders, never all of `wt.noindex/`, where workers now
    write. A git base under a nested `.git` or git dir below its root is refused, as is
    `--git-dir`: a repo a worker planted there ran its `core.fsmonitor` as the coordinator.
  - **A whole-folder denial never covers a `.git` the worker commits into** (`deny_around`): a
    Hive folder inside another, or a local remote that is one, is denied entry by entry.
  - **A worker's `CARGO_TARGET_DIR` is decided once**, at its first launch, by whether any of its
    git folders is a Rust project (`worker.json` `cargo_target`), never by whether the human has
    a built target that moment.
  - `createBackup` joins `ESCAPE_MCP_TOOLS`; reads of other tabs' output, maiTerm's logs and
    diagnostics, and comms are denied to workers. A worker's priming drops the Overlord,
    stack and follow-up lines and says its blocker goes to its coordinator.
- **Still by hand** (they need an interactive tab): spike 2's trust dialog under a managed account
  and after an account switch; `/memory` after suspend and resume, a maiTerm restart and a tab
  reload; and hook events still arriving at a real maiTerm through those relaunches.

**Step 5b's acceptance (2026-10-24, Claude Code 2.1.310, `claude-haiku-5-5`).**

- **Spike 15, every path: passes, as a normal test** (`hive/spike15.rs`, `spike_15_every_path`).
  Each row of the table above is called from a worker tab naming no tab, itself, an ordinary
  tab and its coordinator, and as a worker whose connection was bound to an ordinary tab while
  its header names the worker, through the server's checks in the server's order
  (`refuse_overlord_target`, `refuse_agent_tool`, `queued_verb_caller`, `own_tab_only_refusal`).
  None reaches the window's stores. Everything but `hiveRun` and the three service verbs is
  refused there, a foreign `tabId` included; the Overlord's tools aimed at a Hive tab are refused
  from an ordinary agent too.
  - `hiveRun`: shell syntax and unlisted commands (`/usr/bin/cargo test`, `cargo testx`, the
    human's `npm run tauri:dev`) are refused by its own validation. A listed one goes through the
    real `build_spec` and the queue's real `prepare` (`queue::prepare_in`, against the scratch
    Hive's folder): its line is `cd <worktree> && env -u … K=V … /usr/bin/sandbox-exec -f
    <profile> <argv…>`, nothing but removals and assignments before `sandbox-exec`, no `sh -c`
    outside it, and the profile's write allow and deny lists are exactly `worker_write_lists`
    (plus its job temp and the entry's extra writes), the network closed but for loopback to the
    job's own booked ports.
  - The service verbs, through the real `run::service_verb` into the real queue: an agent-made,
    agent-edited, shared, unknown or port-fixed service is refused, as is any `on` that isn't the
    worker's branch; a human-defined `{port}` service is re-rooted in the worktree and its job line
    is `sandbox-exec … /bin/sh -c '<its command, port filled>'` under the same profile. A second
    start is refused, a restart is a new job and stops the old one, a stop takes only its own copy.
  - maiTerm's own git on worker content passes `-c core.fsmonitor=false -c core.hooksPath=/dev/null`
    and the git dir it recorded.
  - **Not covered, by design for now:** a land check (step 6, not built), and **setup**. A first
    launch's setup still runs unsandboxed in the worker's tab, ahead of its agent
    (`launch::first_launch_setup`): it is the human's command, run on a fresh worktree at the
    landing target's tip before the agent has written anything, so it runs Base's code, not the
    worker's. Moving it under the worker's profile needs a network decision first (a job's
    profile closes the network, and `npm ci` needs its registry), so it waits for the step that
    owns setup again. Step 6c's land checks decided it for themselves: the network stays closed and
    a land check never runs setup. The temporary worktree is seeded instead with what the worker's
    setup and work left in its own worktree (each top-level ignored entry, APFS-cloned, never
    through a link: `land::git::seed_ignored`), made under the worker's sandbox and run under the
    same profile. The cost: a check runs against the worker's installed dependencies, which may lag
    a lockfile Base changed meanwhile.
- **Spike 9, the queued deny: passes** (`hive/probe.rs`, `spike_9_queued_deny_probe`, `#[ignore]`).
  A worker launched by the real `worker_record` and `worker_settings_json`, in a Hive that queues
  `cargo test`; the hook script's port file names the probe's listener, which answers the gate
  with the real `decide_event` and the Hive's queued prefixes, while `MAITERM_PORT` names a closed
  port (its MCP server shows `failed`, so `hiveRun` itself is out of reach). Asked to run `cargo
  test` and `sh -c 'cargo test --lib'`, each call is refused with "`cargo test` is queued in this
  Hive: run it with hiveRun {command: "cargo test"}" (the wrapped one names `cargo test --lib`),
  cargo never runs, `gate.log` has one line per call and `runs.jsonl` one `{"type":"deny"}` line
  per call, both naming the tab. The model stopped and named hiveRun rather than routing around
  it. The installed maiTerm's log gained no line naming the probe's tab or Hive. With MCP down the
  probe can't show the worker then calling `hiveRun`; that half is the hand pilot's.
- **The pilot's queued commands** (`queue::detect_commands`): a folder whose `tauri:dev:isolated`
  script is `scripts/dev-isolated.mjs` is maiTerm, and gets `cargo test` and `cargo build`
  (`cargo`) and `npm run tauri:dev:isolated` (`tauri-dev`, `cargo`; env `MAITERM_INSTANCE={instance}`,
  `MAITERM_VITE_PORT={port}`, `MAITERM_MCP_PORT={port2}`; extra writes for its bundle
  identifier's `Application Support`, `WebKit`, `Caches` and `Logs` folders). It never gets `npm run
  tauri:dev`, which is the human's dev instance: it kills whatever holds 1420 and shares dev's data
  folder. Tested against this repo's own `package.json`, and through spike 15's real `prepare`.
  - `cargo test` runs at the worktree's top, and maiTerm's `Cargo.toml` is in `src-tauri/`, so a
    maiTerm worker passes `--manifest-path src-tauri/Cargo.toml` (`cargo test` is the prefix, so
    `hiveRun` takes it and the gate still denies a direct `cd src-tauri && cargo test`).
  - `{instance}`, not `{worker}`: a slug runs to 60 characters and an instance name to 32
    (`dev-isolated.mjs`, `instance::valid_name`), so a plain `{worker}` failed every task title
    over 32 only after the job had taken `tauri-dev` and two ports. `{instance}` is the slug when
    it fits, else its first 23 characters and 8 hex of its hash (`instance::name_for_worker`): the
    same instance, and the same four folders, every run. Spike 15's worker has a 35-character slug.
- **Not run: the hand pilot.** One worker's isolated maiTerm coming up under its job profile
  beside the dev and installed apps, and `checks` accepting its passing `cargo test`, need a GUI
  and a real Hive. Open questions it answers: whether WKWebView needs folders beyond the four
  extra writes (`~/Library/HTTPStorages/<identifier>` is the likely one), and whether the job's
  `(allow default)` profile, which doesn't restrict signals, should also deny signalling
  processes outside its own sandbox (a job's `lsof … | xargs kill` would reach the human's
  processes; the worker's own Bash is in the same position).

## 14. Decisions

Decided 2026-10-23:

1. **Spawn approval:** spawns within the cap need no card (principle 5).
2. **Landing:** by default the coordinator lands each worker straight into Base (§8.1). The
   integration branch is chosen when the Hive is created (§3, §8.3); its lands were the human's
   until 2026-11-18, the queen's by default since.
3. **Runtime scope:** Claude only in v1 (§12).
4. **The window Overlord** leaves Hive tabs alone (§7.3).
5. **Folders:** one primary plus any number more, git or plain; plain folders are read-only
   inputs (§6.1). Self-answered, per the brief to decide as a pro would.
6. **Gallery:** per Hive, immutable assets with recipes and lineage, filed by tool, owned by
   Rust (§10). Self-answered likewise.
7. **Push:** a Hive setting, default off (§8.5).
8. **Generators:** hosted APIs as MCP servers, skills, local CLIs and local ComfyUI, with Kling,
   fal.ai, WaveSpeed AI, Kie.ai and Higgsfield named, and the `/generate` skill offered as an
   optional install (§10.3). Paid generation brings a per-Hive budget, self-answered.
9. **Autonomy:** the coordinator decides as much as possible; human checkpoints are Hive
   settings; decisions that reach the human become precedents that let the coordinator decide
   them next time, and earn it whole categories (§7.4–7.6). Darryl's direction; the mechanics are
   self-answered.
10. **Undo:** a land log and Undo land, which makes a revert commit, never a reset; a land that
    breaks Base holds further lands (§8.6).
11. **Done:** completion criteria up front, a final report against them, then the Hive goes
    quiet (§11.4).
12. **Retired workers:** their chats stay readable from their cards (§8.4).
13. **Several Hives:** spawn fuses and the quota breaker count across all Hives; budgets stay
    per Hive (§7.8).
14. **Running things:** one shared stack and a run queue, not an environment per worker.
    Infrastructure is shared with a namespace per worker; code-bearing services relaunch on the
    branch they're needed for (§6.9); maiTerm schedules, the coordinator sets priority (§6.8).
    Darryl's direction. Containers are a later per-Hive option, built together with SSH Hives.
15. **Accounts:** every Hive agent spawns exactly as a new agent tab does today, under the
    account a new tab would get, the same as the Overlord (`docs/login.md` §5). No per-Hive
    account picker in v1. Spreading a Hive's load across several accounts is a later idea (§12).
16. **Sandbox:** every Hive agent runs in Claude's sandbox (§6.7), the coordinator included with
    its own profile (§7.1), widened per Hive. Darryl's caveat: **don't kneecap the workers that
    need tools.** So the allowlists are derived by Rust from the Hive's folders and Tools row
    (§10.3), never typed by hand.
    - **Settings**, in each launch's `--settings` so they survive every relaunch (§11.1):
      `sandbox: {enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false,
      filesystem: {allowWrite, denyWrite}, network: {allowedDomains, strictAllowlist: true}}`.
      Without `failIfUnavailable` a missing sandbox runs commands unsandboxed silently; without
      `allowUnsandboxedCommands: false` a blocked command is retried outside it; without
      `strictAllowlist` auto mode adds hosts per command.
    - **What it covers: shell commands only** (Bash, PowerShell, Monitor). Write/Edit, WebFetch,
      MCP servers and hooks run outside it and are bounded as §6.7's table says (mandatory
      `Write(//…)`/`Edit(//…)` deny rules, mirrored on `denyWrite`, plus the command hook's path
      check; WebFetch removed, or gated by a command hook on its host; MCP by the budget, the
      proxy and `--strict-mcp-config`; hooks by no worker writing `.claude/**` or `.mcp.json` and
      reviewers running with `--setting-sources user`). Every hook maiTerm installs is
      `type:"command"`, since the sandbox breaks localhost http hooks (§11.1). Commands maiTerm
      runs for a worker (`hiveRun`, setup, land checks, services on its branch) get the same
      profile at spawn (§6.8).
    - **Network allowlist:** each detected generator's API host (Higgsfield, fal.ai, Kling,
      WaveSpeed, Kie.ai) and the package registries. **Not** maiTerm's MCP proxy (agents reach it
      as an MCP server, never by shell) and **not** any repo's git remote: a host allowlist can't
      tell a fetch from a push, so maiTerm does any fetch itself (§7.3). Every allowed host is
      also a residual exfiltration channel; the allowlist limits reach, it doesn't make content
      private.
    - **Write allowlist and denylist** (§6.7): writes outside the working folder are refused by
      default. `allowWrite` is the worker's other worktrees and `scratch/`; for each worktree,
      the main repo's `.git/worktrees/<name>`, `.git/objects` and per-file entries for its own
      branch (`refs/heads/B`, `refs/heads/B.lock`, `logs/refs/heads/B`), never `refs/heads` and
      never `packed-refs`; the cargo registry and git dirs, the npm cache, sccache and the
      per-worker target dir. `denyWrite` is every repo's `.git/{config,hooks,info}`, each
      worktree's `commondir`, `gitdir` and `config.worktree`, other worktrees' admin dirs,
      `.claude/**` and `.mcp.json`, the hook scripts, any local-path remote and the gallery; the
      human's checkouts are refused by default and carry Write/Edit deny rules. Temp (`/tmp/claude-<uid>`) is shared by every sandboxed session and
      can't be denied, so it is not a boundary and nothing a worker owns lives there.
    - **Localhost** is closed by default: `allowLocalBinding` and a bare `127.0.0.1` in
      `allowedDomains` each open every local port, maiTerm's 8765 and the proxy included. Local
      services (ComfyUI, a dev server) are reached through MCP or `hiveRun`; a worker sees its own
      app through `hiveRun` serve plus `hiveFetch` or `hiveScreenshot` (§6.7); a per-Hive widening,
      if ever, opens one port (`127.0.0.1:<port>`), never maiTerm's own.
    - **Media CLIs** (ffmpeg, ImageMagick, sox, Blender) stay sandboxed and work because
      `allowWrite` names the worker's folders. `excludedCommands` is never used: an excluded
      command gets full disk and network.
    - **A block is a blocker.** `PostToolUseFailure` and `PostToolUse` command hooks parsing
      `<sandbox_violations>` turn a sandbox refusal into an `action` blocker naming the host or
      path, routed to the queen (§7.4). She grants a host herself with `hiveChangeSettings`
      (2026-10-31: at once, within Rust's limits, logged and undoable in Hive settings), refuses
      it with new instructions, or escalates; a worker never works around it.
    - **Native Windows** has no Claude sandbox, so with `failIfUnavailable` a Hive can't run
      there and the Create sheet says so; the conservative choice over an unsandboxed Hive (WSL
      is a later option, §12).
17. **Model routing:** Jev judges each task on narrow dimensions; a visible policy in code picks
    the tier; uncertainty and failures move up; outcomes are recorded so the weights can be tuned
    from evidence. Off until the human turns it on, since briefs go to TypeSafe's API (§7.9).
    Darryl's idea; the design follows the live TypeSafe docs.

**Changed by the 2026-10-23 review.** These override any earlier wording above or elsewhere:

- **A land that touches agent or execution config goes to the human while Landing is Ask me**
  (hooks, `.claude/`, `.mcp.json`, CLAUDE.md/AGENTS.md, git hooks, CI, package scripts, `.envrc`,
  `build.rs`), undo reverts included; handed Landing, the queen decides them (2026-11-21, §8.1).
- **Spending past the budget is never delegable**: not a checkpoint, never earned (§7.4, §7.6).
- **Workers and reviewers are sandboxed and tool-restricted** (§6.7, §6.8); the brief
  explains, the launch enforces. *Superseded for the coordinator by the 2026-10-26 decision
  (§7.1), which overrides this list:* the coordinator is a normal agent tab, with every setting
  source, the account's MCP servers and every tool a normal tab has; only its gate's push
  refusals and its settings' deny rules remain, as speed bumps.
- **No Hive agent pushes.** Only maiTerm's land path does, when Push after land is on (§7.3,
  §8.5). Item 7 is that setting.
- **`galleryDeliver` writes only into the Hive's plain folders**, new files only; anything else
  is the human's Export… (§7.3, §10.6).
- **Hives are not `overlord_exempt`.** The engine skips Hive tabs by `hive_role`; the stack,
  watch scripts, resume and prompt answering keep working (§7.3). Item 4 is that skip.
- **Precedents live in Rust-owned storage**, recorded only from a blocker the human answered,
  outside every agent's memory directory (§7.5).
- **Landing mode is fixed at creation** and isn't a checkpoint; the landing checkpoint gates
  `hiveLand` within the mode (§3, §8.3). Item 2's setting is chosen in the sheet.

## 15. Prior art: what Hive takes and what it leaves

Studied 2026-10-23. The claims below were read from the repos; the main numbers and the
skip-permissions default were checked by hand.

**agency-agents** (github.com/msitarzewski/agency-agents; MIT; ~163k stars; very active). A
library of 282 persona-style agent prompts in 18 divisions, plus playbooks.
- **Takes:** the protocol layer (the brief, pass, fail and escalation templates, as typed
  fields); a reviewer separate from the builder; three attempts then escalate; "inconclusive is
  a fail"; the task-type → builder + checker pairing table; a condensed role catalogue (§7.7).
- **Leaves:** persona text (identity, "vibe", fictional "memories"); installing the files as
  Claude subagents; its 7-phase "agency" pipeline built on 12–24-week phases; numeric quality
  gates an agent can't measure; its orchestrator's hard-coded roster.

**ruflo** (github.com/ruvnet/ruflo, the renamed claude-flow; MIT; ~79k stars; one main author;
several releases a day).
- **What it actually is:** a coordination ledger (JSON and SQLite) around Claude Code's own
  subagents. Its "agents" are records rather than processes, its consensus is a vote tally in a
  file, and its own 2026-05-29 audit found faked benchmarks, an inert "LoRA" and a reward sign
  bug.
- **Takes:**
  - the never-shrink rule for a curated `MEMORY.md`, and provenance on memory (§9);
  - receipts, and "registered ≠ reachable ≠ healthy ≠ done" (§7.7);
  - a launch fuse checked before spawning, with a quota breaker (§7.8);
  - one owner for shared manifests and lockfiles (§7.7);
  - "learning may propose, never widen its own authority" (§7.8);
  - for worktrees, a namespaced branch per worker and detached worktrees for read-only agents
    (reviewers).
- **Leaves:**
  - agents as ledger rows: maiTerm owns process truth (principle 8);
  - LLM "consensus" and Byzantine voting;
  - one SQLite vector store shared across processes;
  - workers as subagents inside the coordinator's own process, which loses isolation,
    per-worker accounts, cost attribution and visibility;
  - keyword "routing" with fixed confidence numbers;
  - its 108 persona agents.
- **Red flag:** its `hive-mind spawn` declares `dangerously-skip-permissions` with
  `default: true` (`v3/@claude-flow/cli/src/commands/hive-mind.ts:604`), so its Queen runs with
  every permission prompt skipped unless the user opts out. **Hive never launches an agent with
  skipped permissions.** Its agents run in auto mode, under the limits of §7.4.

## 16. Build order

1. Extract `ChatColumn` from `FocusView`; Loom unchanged. Ship alone. **Built** (`b7116db0`).
2. The `isStripHidden` / `isServiceTab` predicates replace the service-only checks (Rust + TS),
   sorted by the §5 call-site table. Narrowed to the swap itself: behaviour-neutral **for service
   tabs** only, since no `hive_role` tab exists yet; the Hive-specific answers (Loom, mesh,
   browser link, account-switch reload) land with the step that first creates Hive tabs.
   **Built** (`dc2949ca`).
3. Hive workspace: `Workspace.hive` (§3.2, landing mode fixed at creation), the sheet (folders,
   stack step, Tools detection for the Tools row), the Hive folder on disk, coordinator read
   copies, the hidden coordinator tab, `HiveView` with the coordinator column only. This step
   also owns, because the coordinator is the first Hive agent launched:
   - the **launch record and launch builder** (§11.1), with every relaunch path for a
     `hive_role` tab going through it;
   - the coordinator's **sandbox profile and restricted tool set** (§7.1), the push denies and
     fail-closed hook (§7.3, §6.8);
   - the command-type hooks (§11.1), and trust written where needed, to every account root
     (§6.6); `navigateToTab`/`openOnTab`, the Hive answers
     of §5's call-site table (Loom, mesh, browser link, account-switch reload) and the lifecycle
     table (§11.2) for Hive tabs; the engine's `hive_role` skip in place of `overlord_exempt`
     (§7.3).
   Not done until spikes 1, 2 and 13 (§13) pass.
   **Built 2026-10-23**, in five parts:
   - 3a `2e95b6b7`: the record, the folder on disk, trust writes and the lifecycle refusals;
   - 3b `d474f767`: the launch builder, the settings, the command hooks and the fail-closed gate;
   - 3c `7988a843`: every relaunch path through the builder, and the Hive answers;
   - 3d `6e25debb`: the Create sheet, `hive_create` and `HiveView` with the coordinator column;
   - 3e: the acceptance probes (`hive/probe.rs`).

   Spikes 1 and 13 and the fail-closed gate pass as automated probes against the real generated
   launch (§13.1). Spike 2's trust write is unit-tested against scratch account roots. Its
   interactive half, the dialog under a managed account and after an account switch, is still
   checked by hand, along with `/memory` across suspend, restart and reload.

   **Downgrade:** an older build drops `Workspace.hive` and `hive_role` on save. The tabs come
   back as ordinary shells with no resume command, and the Hive folder stays on disk.
4. Workers: worktrees per folder, `--add-dir` (the gallery's included), setup, the role
   catalogue, fuses, `hiveSpawnWorker`/`hiveListWorkers`/`hiveReport`/`hiveRestartWorker`,
   static cards, `hiveOwnsPrompt` (§4.7; until `hiveAnswerWorker` ships in step 7 the
   coordinator can't answer a prompt, so the gate returns false and every worker prompt reaches
   the human as today). This step owns:
   - the worker **sandbox settings** of §14.16 (allow/deny lists derived from folders and the
     Tools row, localhost closed, `failIfUnavailable`), the mandatory Edit/Write deny rules and
     the `PostToolUseFailure` command hook that turns a block into a blocker;
   - the **spawn reservation** (§7.8): cap, spawn counts and breaker taken under one Rust lock
     before any worktree exists, released on failure or timeout;
   - every worker launch and relaunch through the step 3 builder.
   Receipts accept **commits, files and assets only**; `checks` waits for 5b. Gated on spike 10
   (and 14); on native Windows the sheet refuses to create a Hive (§14.16).
   **Built 2026-10-24**, in six parts:
   - 4a `3e8c0b56`: `worker.json` (`hive/worker.rs`), a worker's worktrees, `.worktreeinclude` copy and
     slim cargo seed (`hive/worktree.rs`, over the git helpers moved to `hive/git.rs`), and the
     role catalogue (`hive/roles.rs`), listed in the coordinator's brief. Nothing launches a
     worker yet.
   - 4b `bd22543e`: a worker launches through the step 3 builder: `launch::worker_record` (auto mode,
     `--disallowedTools`, its own temp and cargo target), `settings::worker_settings_json`,
     `scratch/brief.md` and the worker's invariant rules, `gate::worker_scope`, the worker branch
     of `session_started`, and `hive/sandbox_events.rs`. Nothing calls it yet but tests and the
     acceptance probe (§13.1).
   - 4c `c9e37a8e`: the fuses and the spawn reservation (`hive/fuses.rs`): cap, hour and day counts and
     the breaker under one `std::sync::Mutex`, the counts and breaker in
     `<app data>/hive/fuses.json` (not the state file: Rust's alone), pending reservations in
     memory with a 120 s expiry and released on drop. The StopFailure wiring reads Claude's own
     words ("You've hit your session limit · resets 3pm (Zone)", 2.1.310): a reset within 24 h
     trips the breaker and tells every other coordinator (the notice and refusal show Claude's
     own minute; the breaker holds to its end). A weekly, monthly, dated or unparseable one, a
     third waited limit on one tab within 24 h (auto-continue read as re-arming twice, counted
     in memory), or a retried 429 (`API Error: …`) on a tab not known to run on a plan (spawned
     under a managed account with a plan read back) pauses that Hive (`status = "paused"`,
     `hive-changed` to its window). **Rust files the human's blocker itself**, in the same
     write: an `action` blocker on a "Hive paused: usage limit" row on the coordinator's tab,
     sent to the tasks store over `mailink-tasks-changed`, because the coordinator is often the
     agent at the limit (a weekly limit is every agent's on that plan). Its coordinator is told
     only when another tab hit it, and told not to ask again. A plan's capacity 429 does
     nothing. The tab that hit the limit is never typed into. `hive_resume` un-pauses and
     closes the row (no button yet). Nothing reserves yet: `hiveSpawnWorker` (4d) does.
   - 4d `264ec00d`: `hiveSpawnWorker` and `hiveListWorkers` (`hive/tools.rs`). A spawn registers
     under one lock, then reserves, makes the worktrees, runs the preflight (Claude's version,
     repo trust), writes the launch record and puts the hidden worker tab and its task row in one
     unsaved write; the window adopts them over the Hive's own request channel
     (`hive-frontend-request`, `hive/rpc.rs` and `src/lib/hive/rpc.ts`, unreachable from MCP), and
     only then is it saved and the reservation committed. Every failure after the reservation
     takes back the tab, row, worktrees, branches, task folder and slot. A worker with unmet
     dependencies waits without a slot. `tools/list` shows Hive tools only to their role, and Rust
     refuses Hive tools to the wrong role, escape and Overlord tools to every Hive agent, and an
     `initSession` that would rebind a Hive agent to another tab. A reload moves `worker.json`'s
     tab; live workers remount when the Hive view does.
   - 4e `54ee4d6a`: `hiveReport` (`hive/report.rs`: commits must be on the worker's branch and not already on
     its landing target when it started; files must exist in its worktrees or scratch, symlinks
     resolved; `assets` and `checks` refused until steps 8 and 5b; `done` needs one), and the
     coordinator's `hiveMessageWorker`, `hiveStopWorker` and `hiveRestartWorker`
     (`hive/control.rs`). A stop marks the worker `stopped` before it signals, and signals only a
     `claude` the terminal shows in front, through `kill_pty_foreground_job`; anything else in front
     (a first launch's setup, with `&& … claude` typed after it) or a front it can't read refuses
     the stop and puts the phase back, since a `stopped` agent would run uncounted. A restart takes
     only a `failed` or `stopped` worker, or a `running` one at its shell's empty prompt (or whose
     tab is gone); one stopped before it ever launched goes back to `waiting` instead. It needs no
     agent in front, takes a reservation with its own slot not counted twice, and types the
     builder's line through the follow-ups' empty-prompt gate (`followUpsStore.relaunchAgent`), or
     mounts the tab, or gives the task a new hidden tab when its tab is gone. A relaunch the window
     never answers puts an exited `running` worker back `failed`, so a late wake types nothing, and
     a new tab's unanswered spawn gets its `hive.unspawn` queued after it. A waiter's launch writes
     `launching` only over the `waiting` record it read: a stop meanwhile stands. Every Hive task write
     is a window verb the tasks store applies (`hive.task`: note, status, blocker), and a rolled-back
     waiter's row is put back (`hive.unspawn` `restore_task`), never removed. Everything maiTerm
     types into a Hive agent goes through `hive/deliver.rs`: the draft-hold gate, and a hold while
     that tab waits out a usage limit (the reset `assess_limit` saw, in memory), re-armed waits
     included, and the draft-hold queue holds maiTerm's own messages through one too; worker text
     is `frame_escape`d (no `⟦`/`⟧` or look-alikes, no line opening `[maiTerm]` after any line
     break a reader honours, U+2028/2029 included, no control or invisible characters).
     Crashes and sandbox refusals are read off a worker's own `via=hive` hooks ahead of the mod
     dedup (`hive/events.rs`, which would otherwise drop that copy for the mod's): a SessionEnd
     (not `/clear`) with the shell back at its prompt, or a PTY that exited on its own, fails a
     `launching`/`running` worker and tells the coordinator (a PTY's worker is found by its
     `worker.json`, since the window closes the tab on `pty-close`, often first); a refused host or path files one
     `external` blocker per target (`violations_seen`) and tells the coordinator it can't widen
     the sandbox. Waiters (`hive/waiters.rs`) are polled after every Hive task write, report,
     stop, crash and resume, one poll per Hive at a time: met = the dependency's task is done (or
     its row gone), failed or dropped blocks with one notice, and a launch refused past its
     reservation backs off five minutes. The worker and coordinator settings also deny the
     Overlord's tools (`OVERLORD_CALLER_TOOLS`). Not yet: a poll when the breaker's reset passes
     (the next task write does it), and the hold for a usage-limit wait is lost on a restart.
   - 4f: static cards and the board. `hive_workers` returns the board (`tools::board_view`, the
     view `hiveListWorkers` also reads, without its git count): each worker's record with its tab,
     dependencies as task ids, and times, plus the headroom. `HiveView` refetches it when its
     window hears `hive-workers-changed` (`emit_to`, never a broadcast), when its tasks change,
     when its Hive's status or its workers' tab ids do, and at the board's `refresh_at` (Rust's
     instant for a change no event reports: the breaker ending, a spawn leaving the hour or day).
     It never polls. Besides the tools, three paths change a worker's view outside a tool call, and
     each emits: a session start that moves `launching` to `running` (`SessionStart.phase_changed`),
     a reload's `remap_worker_tab`, and a tripped breaker (to every Hive). Starting is
     `launching` (or `waiting`) only: a running worker with no hook state, as after a webview
     reload, reads Idle. A Needs-you card always shows its count. A card's lane, blocker, note and agent state are
     read live from their stores (`src/lib/hive/cards.ts`: `cardState`, `sortCards`, `waves`), so
     none of it waits on a fetch. The step 4 states are Needs you (a blocker on a task in Blocked,
     or a permission prompt or AskUserQuestion while the worker is live), Blocked, Working,
     Starting (with its `wait_reason`), Idle, Reported, Failed/Stopped and Suspended. A busy agent
     reads Working even in `reported` or `blocked`, since a coordinator's message sets it going
     without changing its phase. Waves wrap under each other on a narrow board instead of
     scrolling it sideways. A card has no buttons: a click sends `HIVE_OPEN_COLUMN` (with the
     task id, since a waiting worker has no tab), which focuses the card until worker columns
     arrive in step 5. `hiveOwnsPrompt` (TS: `notificationDispatch.dispatch`, fed a `kind` by
     agentState's permission and question notices and by command completion) and
     its Rust twin `hive::owns_prompt` (`ring_devices`, which every doorbell path goes through)
     return false until step 7. Not yet: a watch script waiting doesn't count toward Needs you.
5. The activity feed, diff stat, worker columns, raw terminal (`fixedSize`, spike 3), keyboard.
   **5a built** (the pushed feed, Rust only, nothing renders it yet): `hive/diffstat.rs` measures
   each worktree (merge base with `refs/heads/<target>`, else `base_sha`; total, committed,
   untracked) on the git dir `worker.json` recorded, never the worktree's own `.git` file, which
   is the worker's to rewrite; with `--no-ext-diff --no-textconv --no-color`, `LC_ALL=C` and
   `diff.autoRefreshIndex=false`, since git 2.54's `git diff` wrote the refreshed index back with
   `GIT_OPTIONAL_LOCKS=0` set (a test holds the index byte-identical). `hive/feed.rs` holds the
   per-key `Debounce` (the first touch sets the deadline, one compute per key at a time, a touch
   during one queues one rerun) and the worker meta (`mailink::tab_agent_meta`: `getTabMeta`
   without the `pending_queue` scan). `events::observed` routes through `feed_actions`:
   PostToolUse(Failure) on Edit/Write/MultiEdit/NotebookEdit/Bash/PowerShell → diff stat (5 s),
   Stop → both, SessionStart → both (meta 2 s); an accepted report touches the diff stat, a
   rolled-back spawn forgets both. Pushed as `hive-diff-stat` / `hive-worker-meta` by `emit_to`
   only when changed; `hive_diff_stats` / `hive_worker_metas` answer the view's mount from the
   cache, computing a missing entry once. No timer exists for an idle worker. Windows CI and
   `git_in_worktree` (every maiTerm git call into a worker repo uses the recorded admin dir):
   `fbee5a95`.
   **Part b built** (`6fce3fb5`): cards carry the activity line (`hive/activity.ts`, from hook
   state; the last tool held 4 s, a long tool still named after agentState's stale timer clears
   it, via `staleTool`), the diff stat and model/context from the push (`stores/hiveFeed`), and
   dependency strings (`hive/strings.ts`). A 30 s clock drives age labels only.
   **Part c built** (`f0efeae2`): worker columns (`WorkerColumn.svelte`, transcript only, so no PTY width ever
   changes), the layout and its give-way (`hive/columns.ts`; the focused or just-opened column is
   never the one squeezed out), per-workspace view state in localStorage (`stores/hiveView`), and
   Files following the focused column: a Hive tab's place is `source: "hive"`, rooted at its
   worktree (worker) or read copy / plain primary (coordinator), always re-rooting, a human pin
   still winning.
   **Part d built** (`fd2bf322`): the raw terminal (§4.5). Every Hive PTY spawns at 120×40
   whatever the frontend asks (`HIVE_PTY_SIZE`, `AppState.fixed_size_ptys`), and `resize_pty`
   refuses any change to one with a repaint (`resize_plan`; a Hive tab that missed the spawn lock
   locks on its first resize). `TerminalPane`'s `fixedSize` mode skips every fit (`fitAndSync`)
   and never creates its ResizeObserver. Show terminal opens a split under a column's chat
   (`HiveTerminal.svelte`, `data-hive-terminal`, scrolling both ways), and `+page` makes Rust
   render a Hive terminal only while the layout shows it. Every applied resize is logged
   (`pty resize applied`), which spike 3's live check counts.
   **Part e built** (`42aa772a`): the keyboard (§4.6, `hive/keys.ts`). `+layout` reads the Hive's Cmd keys
   ahead of its tab handlers, only while the active workspace is a Hive, and sends them to
   `HiveView` as `hive-key` (so Cmd+1-9, Shift+[ ] and W never reach a hidden tab); they count
   as `isAppShortcut`, so they work from a composer, the Files tree or a raw terminal. Cmd+1
   focuses the coordinator's composer (expanding its strip), Cmd+2…9 open badges 1…8,
   Cmd+Shift+[ ] cycle coordinator → board → shown workers (a coordinator the human collapsed is
   skipped), Cmd+W closes the focused worker column on a second press within 2 s (a toast after
   the first; never the coordinator, never an agent), and Cmd+Shift+Y is bound and does nothing
   until a second view exists. Escape, read by `HiveView` after anything inside handled it: a raw
   terminal's own; in a composer, blur, leaving the keyboard on its worker's column; there, close
   it. **Step 5 is complete.**
5b. The stack feature first: any service on any branch (§6.9: `Tab.service_target`, re-rooted
   cwd, placeholders, Run on ▸, copies per branch, `shared_from`). Then the Hive run queue:
   namespaces, job kind, `hiveRun`, leases, the PreToolUse deny, pressure-aware capacity, and
   jobs under the worker's sandbox profile (spikes 9 and 15). `checks` receipts by job id
   (§7.7) arrive here. For maiTerm as the pilot repo, the `tauri:dev` data-folder and port
   override comes first. No batching yet: it needs landing.
   **Part 1 built** (`0e1e4335`): `MAITERM_INSTANCE=<name>` (debug builds only) runs an isolated
   dev instance on `com.aiterm.dev.<name>` (`src-tauri/src/instance.rs`; every data-folder path
   goes through `persistence::app_data_dir`, held by a source scan). It makes no global writes,
   runs no maiLink unless `MAITERM_MAILINK_PORT` is set, binds `MAITERM_MCP_PORT` exactly, and
   its tabs never inherit the parent's port and auth. `npm run tauri:dev:isolated` needs
   `MAITERM_INSTANCE` and `MAITERM_VITE_PORT`. With it, spike 15's three hardenings: definition
   edits only on agent-made services (`Service.agent_edited`), all stack tools own-tab-only,
   and shell-typed trigger values must be shell-inert (`triggers/shellInterpolate.ts`).
   **Part 2 built** (`5cbf67b6`): copies in Rust (`src-tauri/src/stack/`). A target is `""`,
   `checkout:<abs>` or `branch:<name>` (a detached checkout under `<app data>/stack-wt.noindex/`);
   the cwd is re-rooted onto it; placeholders are charset-checked data, never quoted; the port
   book probes every address family. A service with no target and no placeholders resolves to
   today's fields without running git. Pruning keeps a checkout with untracked work.
   **Part 3 built** (`f75ba5e7`): copies in the store (every runtime map keyed by copy key; a
   service that only ever ran in its own folder behaves as before, pinned by `stack/model.ts`
   tests), Run on ▸, `shared_from`, the agents' `on` argument, and the Create sheet's real Stack
   step (docs/stack.md §14). Services can't yet start inside a Hive workspace: part 4 lets
   service and job tabs exist there.
   **Part 4 built** (`55960c5b`): the run queue engine (`hive/queue.rs`, `job_sandbox.rs`,
   `pressure.rs`). One machine-wide queue by priority then age; pools cargo 2, tauri-dev 1,
   e2e 1, gpu 1 across Hives (a Hive may only lower its share), `migrate:<ns>` exclusive per
   Hive. A job runs in a hidden bound tab as `sandbox-exec` under a profile built from the
   worker's own write lists (loopback only to its own and leased ports, no TIOCSTI, symlinks
   resolved first), its line built in Rust with no `sh -c`. It ends only on a D after its own
   B plus an exit mark the shell writes outside the sandbox, or when its terminal dies. The
   marks say how it went: the exit mark with no pass mark is a failed run, whatever the D said
   (the line ends in a `touch`, so the shell's D after a failed job is 0; until 2026-11-14 that
   D was ignored and every failed run hung to its timeout). The queue's ticker also ends a
   running job whose exit mark is 5 s old with no D seen.
   Leases hold a stop or retarget behind the jobs using a copy. Memory pressure, sampled only
   while a job is queued or running, stops new starts and spawns.
   **Part 5 built** (`1aec6dda`): the worker-facing half (`hive/run.rs`). `hiveRun` refuses shell
   syntax, matches a queued command word by word and takes everything but its words from that
   entry; it answers at once (or inline within 5 s) and the result comes as one `⟦HIVE RUN⟧`
   through the delivery gate, kept in `worker.json` `pending_runs` until it is typed, so a crash
   or reload delivers it once and a restart turns an open run into "interrupted". The
   coordinator's `hiveRunPriority`. A worker's direct run of a queued command is denied by its
   gate with the `hiveRun` to make, logged to `gate.log` and `runs.jsonl`. A worker's
   `startService`/`restartService`/`stopService` are routed in Rust into the queue (a
   human-defined `{port}` service, on its own branch, under its sandbox). Release on stop, crash,
   retirement, a dropped task and suspend, told once. `checks` receipts by job id, checked
   against the run log (its task, its branch, exit 0 on a committed tree that didn't change while
   it ran, the reported tip an ancestor of the job's commit). `RunQueueModal` edits the queued
   commands. Fix-ups along the way: `587c9fe3` and `f1bb8d6f` (Unix-only tests for shell
   metacharacters in branch names), `b1abcf78` (run-queue lines swept into an unrelated commit).
   **Part 6 built** (2026-10-24): the acceptance. Spike 15 as a
   normal test (`hive/spike15.rs`), spike 9's queued deny as an ignored probe that was run and
   passes (`hive/probe.rs`), the pilot's queued commands for maiTerm itself
   (`queue::detect_commands`), and §6.9's details moved into `docs/stack.md` §14 (§14.7 for jobs,
   leases and the worker's verbs). Results in §13.1. `queue::prepare_in` and
   `run::service_spec` split out of the job start and the worker's service verb so the test runs
   their real code against a scratch Hive. **Not done:** the hand pilot (a GUI), and setup under
   the worker's profile (§13.1). **Step 5b is complete** but for those.
6. Reviewers (`hiveVerdict`, three attempts, escalation). Landing: land to Base (default)
   pinned to the reviewed sha, including several repos, the config-touching land rule (§8.1),
   the approval mode (chosen at creation, §3) through agent requests; the **land log and Undo**
   (`hiveUndoLand`, §8.6); then **batched land checks** over workers already passed to
   `hiveLand` (§6.8); retire; delete flow.
   **6a built** (2026-10-24): retirement, retired chats and
   deleting a Hive. `worker.json` gains the phases `landing` (live, §3.1), `landed` and
   `retired`, and `retired {reason, at, kept, landed}` and `undone` (`hive/worker.rs`).
   `retire::retire_worker` moves the phase first (so the exit is no crash), SIGTERMs a running
   agent and waits up to 5 s for its prompt, releases its runs, drops its tab and moves its row
   (`hive.retire`; the row stays), then removes each worktree only when its `.git` file names the
   recorded admin dir and git on that dir reports nothing uncommitted or untracked (never
   `--force`); branches and `scratch/` stay, the cargo target and claude-tmp go.
   `hiveRetireWorker` (coordinator) takes a stopped, failed, waiting or reported worker, its task
   to `dropped`. `get_task_transcript` reads only recorded paths that canonicalize to a `.jsonl`
   under a Claude `projects/` folder, 200 turns per session, a `session_divider` between them;
   `ChatColumn`'s `retired` source is read once and read-only. `hive_delete_preview` /
   `hive_delete` (`hive/delete.rs`, `HiveDeleteSheet`): refused while a worker is landing; clean
   worktrees go (workers', the read copies, land temp ones forced once vouched for), dirty ones,
   scratch with work, every branch and the gallery (unless ticked) stay; the trust maiTerm wrote
   is removed, open agent requests of the Hive's tabs fail, the rows stay with their tabs cleared.
   **6b built** (2026-10-24): reviewers (`hive/review.rs`).
   `hiveSpawnWorker {reviews}` takes a worker that reported done, one live reviewer at a time,
   none while an escalation is open; the reviewer keeps `hive_role = "worker"` and is told apart
   by `worker.json` `reviews` (builder task id) and `reviewed` (folder → pinned sha). Its folders
   are `worktree::create_review_worktrees`: `git worktree add --detach` at the builder's branch tip
   read from the repo's refs, no branch, so its sandbox gets no ref entries. **It launches with
   `--setting-sources local` from its own empty `scratch/`, not §7.7's `user` nor plan D1's
   `project`**: user settings widen the sandbox, and under `project` Claude 2.1.310 loads
   `.claude/skills`, `commands` and `agents` from every `--add-dir`, which a builder can commit
   into its branch past its denyWrite (`git update-index --cacheinfo`) or write into its own
   scratch (measured: a skill and a subagent in an add-dir were listed under `project`, not under
   `local`). The copies go in as `--add-dir`, no
   `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD`, no setup commands (they would run the builder's
   code unsandboxed), and the builder's scratch readable. Instead each copy's lockfile install
   (the frozen one, `npm ci`) is queued for the reviewer as it launches
   (`run::queue_reviewer_installs`, 2026-11-19): a job under its own profile with the
   registries through the proxy, a run it is owed, so it starts building once the ⟦HIVE RUN⟧
   arrives rather than spending turns asking for packages. `hive/probe.rs`
   `hive_reviewer_never_loads_the_reviewed_branchs_settings_probe` planted a SessionStart and
   UserPromptSubmit hook, a CLAUDE.md, a skill, a slash command and a subagent on the branch: none
   loaded, and maiTerm's own `--settings` hooks still ran (run, passes, 2.1.310; under `project`
   it fails on the skill). A reviewer never restarts (`hiveRestartWorker` refuses it: one live
   reviewer per builder is checked only at spawn, and its copies stay pinned), and a verdict is
   refused while the builder's branch tips differ from the reviewer's `reviewed`.
   `hiveVerdict` (Rust refuses it to a builder and `hiveReport` to a reviewer): a fail needs an
   issue, a pass carries none, 20 issues and 2,000 characters a field; the builder's task note
   first, then `Review.verdicts`; a fail below 3 goes back to the builder ("Fix only these; add
   nothing", `reported` → `running`, task `active`, only once delivered), the third escalates and
   the builder isn't told; the coordinator gets `⟦HIVE VERDICT · title · fail n/3⟧` with every field
   flattened and escaped. The reviewer is retired 3 s after its answer, and a retirement that
   timer never got to (maiTerm quit inside it) is owed: the waiters poll retires any reviewer whose
   verdict is in its builder's `review.verdicts`, a mount never relaunches one, and spawn ignores
   it (task `done`, its detached
   copies removed with `--force` once their `.git` is vouched for, scratch kept). `hiveResolve`:
   `accept` records, `revise` delivers a brief kept in `brief_revisions` (the builder's brief.md
   carries it) and resets the attempts, `reassign`/`decompose`/`defer` retire the builder, task
   `dropped`. Cards show "Reviewing #3 x" and the builder's review line.
   **6c built** (2026-10-24): the land engine and `hiveLand`
   (`hive/land/`), land to Base on the coordinator's checkpoint only. `hiveLand {worker, summary,
   commits, order?, accept_review?, fix_forward?}` refuses, before anything is written: a worker
   that isn't reported done (or a held land), commits that aren't exactly its repos with full shas,
   a branch tip that moved, a dirty worktree (untracked included), an agent mid-turn (its hook state
   `Active`), a review still running or whose last verdict isn't a pass at exactly these shas
   (`accept_review` after `hiveResolve accept`), a detached Base, and, until 6d, anything that needs
   the human (Landing = Ask me, in either mode, or the config rule). `worker.json` `land` holds the
   state, persisted before every irreversible step. The lock (`land/lock.rs`) is
   `<common dir>/maiterm-land.lock` by `create_new`, stale when its pid is gone or is ours and not
   held; waits wake on a condvar and re-read every 2 s; `hiveLand` waits 10 s, then the land carries
   on in the background and tells the coordinator who holds the lock after an hour. Step 1
   (`land/git.rs`) merges Base's sha into the pin in `wt.noindex/land/<L>/<folder>` (hooks off,
   C locale, no rerere, unsigned, `maiTerm Hive` when the repo has no identity); a conflict answers
   the files, aborts and puts the worker back in Reported. The config rule (`land/config_rule.rs`)
   errs wide (D9; `package.json` by its parsed `scripts`; a folder pattern matches the folder's own
   path, a changed symlink standing for any part of a pattern counts, and a link in the tested tree
   standing for one puts its target on the list, so `.claude -> tools/agent` can't carry a hook past
   it). The land check runs the folder's land check only, never its setup (the job's network is
   closed; §13.1 has the decision): the worker's ignored entries are seeded in. It is a queued job
   (`JobSpec.land`, `land:<folder>` plus the matched entry's needs, priority 100) whose cwd is the
   temporary worktree, under the worker's lists with that worktree added (its `.git` and every other
   land's folder still denied) and `land/<L>/.tmp` as its temp; its end goes to
   `land::driver::check_ended`, and only its HEAD is rechecked (a setup may rewrite a lockfile).
   Step 2 fast-forwards Base's checkout (`--ff-only --no-autostash`; a file in the way, a checkout
   mid-merge or a locked index holds; nothing stashed) or compare-and-swaps the ref; Base moving
   redoes step 1 and the check, three tries, then holds. Several repos: every step 1 and check
   before any step 2, then in `order`, stopping at the first hold ("Landed web; holding api: …"); a
   failure once something landed holds instead of refusing, and a held land resumes with the same
   commits, reusing a tested commit while Base hasn't moved. A held land is never a dead end
   (`land::held`): its worker may report again (a conflict it must resolve), stop, or be retired
   (abandoning the rest; what landed stays landed, the land kept as history), and a resumed partial
   land keeps its landed repos' pins while a repo still to land may take a new commit, its tip and
   its review checked for the unlanded repos only. Each repo is pushed (Push after land: never
   forced, hooks off, 60 s; a refusal holds only the push) and logged (`logs/lands.jsonl`,
   `land/log.rs`) right after its fast-forward; then the worker retires as landed, task done, its
   branch moved to what landed, the coordinator's read copy following Base. The land reads
   `landed` only once the worker has retired: until then it stays `advancing` with every repo
   landed, so a restart (or a retirement that fails) holds it and the next `hiveLand` retires the
   worker. Deliveries to a landing worker are held (`deliver::hold_for_land`) until the run ends; a
   running land's worker can't be stopped, retired or report; delete is refused only while a land
   runs (`land::in_flight`). `land::reconcile` at startup settles a land caught in step 2 from the
   repo and holds it. Cards read "Landing · held" with the reason, and a Landed card "Landed · push
   held: <reason>" (its land rides on the card once landed).
   **6d built** (2026-10-24): the human's approval
   (`hive/land/approval.rs`), as agent requests of kind `hive_land` (`hive_undo` is reserved for
   6e). Rust alone files them (`agent_requests::file_hive`, from the coordinator's tab; the window
   path refuses both kinds), one per land (`args.land_id`; a newer land of the task supersedes the
   card), exempt from the five-per-tab cap, no deadline. Three things file one: the config rule
   in any mode, after every repo's step 1 and check and before any step 2 (one card for the whole
   land); Landing = Ask me (in either mode), at `hiveLand`, before step 1. While a card waits
   the land is `awaiting_human`: no lock, no temporary worktree, no delivery hold, `tested` and
   `base_before` kept; its worker may be stopped, retired or report again, which withdraws the card.
   Every word on it is maiTerm's ("Land “Title” into main in web", the diff stat from the target to
   each pin, the config files by repo, why it asks, the review standing, each repo's land check
   command or that it has none, and whether maiTerm pushes after) but the reason, which quotes
   the coordinator's summary. `decide` approves in Rust (`approval::on_approved`), never in a window:
   the land takes the human's say-so and, per repo, the config fingerprint on the card, then runs
   from where it stands, the locks taken again; Base unmoved means step 2 on the stored tested
   commit, Base moved means step 1 and the check again, and a config change that no longer matches
   the approved fingerprint files a new card. The check and the push are stored with the card
   (`args.terms`): if either setting changed while it waited, the approval lands nothing and a new
   card asks again, for an undo too (compared when the human approves, not again during the land).
   A tested merge is reused only while the check it passed (`LandRepo.check_command`) is still the
   folder's; otherwise step 1 and the new check run.
   **The fingerprint is each caught file's blob before
   and after** (`config_rule::caught`), not a patch-id: it covers binary files and links, and errs
   toward asking. The integration mode merges exactly the pinned sha `--no-ff` into `hive/<slug>`'s
   tip in the temporary worktree ("Land <title> (<sha7>) [maiTerm <L>]"), checks it, and advances
   the branch by fast-forward in the coordinator's read copy (which holds it) or by compare-and-swap;
   the read copy isn't detached after. An approved land whose worker's branch moved on since its pin
   lands the pin, and the worker stays, back in Reported, its branch unmoved ("the newer commits need
   a land of their own"). The log line says `by: human`, the `request`, and in the integration mode
   `kind: integration` with its `merge_commit`. A denial refuses the land (the worker back
   in Reported, a task note, the coordinator told), or holds what's left once something landed.
   Rust settles the request and sends its own `⟦HIVE LAND⟧`; the window skips Hive kinds when
   carrying out and when telling the asker (`src/lib/hive/requests.ts`), and announces each card
   once. `approval::refile_pending` files every waiting card again at startup under its id and
   first filing time. The card shows in the Loom's Decisions, on the phone, and in the worker's
   column; the worker's card reads Landing · waiting for your approval (§4.3 row 7).
   **6e built** (2026-10-24): the land log view, Undo and the
   post-land check. The log is folded, never edited (`land/log.rs` `fold`): an `undo` line marks
   the line it `undoes`; per repo, a land or undo whose land check passed on exactly the tree that
   landed (`check: passed`, `tree_landed == tree_tested`) or a passing `base_check` is a pass, and a
   failing `base_check` makes every line since the last pass *suspect*, until the next pass clears
   the repo and its lines. Undo (`land/undo.rs`, state in `logs/undos/<U-…>.json`) takes the repo's
   land lock and reverts against the target's tip: a fast-forward land as one commit holding
   `merge-tree --write-tree --merge-base=<base_after> <tip> <base_before>` (git 2.40+, refused in
   words below), a merge-commit land (integration, later batch members) by `revert -m 1` in a
   temporary worktree; a conflict refuses ("fix forward"), nothing to revert refuses, then the
   config rule, the land check under the new `land` profile (`queue::PROFILE_LAND`: only the
   temporary worktree, its temp folder and the shared package caches, the repo's `config`, `hooks`
   and `info` denied, its own cargo target in the land temp folder, seeded from the checkout's, and
   the checkout's ignored `node_modules` folders cloned in — `land::git::seed_dependencies`,
   2026-11-19, as the post-land check's are: with none, a re-check of Base failed on a missing
   install and marked a good Base suspect. Never a `.venv`: its scripts and an editable install
   name the folder it was made in, so a copy runs the human's checkout instead of Base),
   step 2 with the dirty hold and three Base-moved rebuilds; a held undo resumes on the next undo
   of the same line. It logs `kind: undo`, marks the worker `undone` (its waiters block, "…'s land
   was undone") and never reopens it. `hiveUndoLand {land, reason}` (coordinator; refused in an
   integration Hive whose lands the human approves; `L-…` alone only for a one-repo land) files a `hive_undo` card when the revert
   changes config; the human's Undo (`hive_land_log`, `hive_undo_preview`, `hive_undo_land`;
   `LandLogModal` from the header and the worker column's menu) is a direct command whose inline
   confirmation names the repo, the branch, the commits and the config files, and is refused if the
   revert's config fingerprint is no longer the one it showed. The post-land check
   (`land/base_check.rs`, `B-…`, in memory, its leftovers swept at startup) runs the land check alone
   on the target's tip after a land or undo check fails and after a land whose landed tree isn't
   the tested one; Base failing alone tells the coordinator the suspects and to undo or fix forward
   (a blocker if it can't), and `hiveLand` there is refused without `fix_forward`. Cards read
   Landed · suspect; the column menu has Retry held land (`hive_retry_land`, the land's own pins)
   and Undo land…. A delete waits for a running undo. **Decided here:** the land profile writes the
   shared package caches too (cargo's registry lock, npm's cache), or no build could run in it; an
   undo that finds the lock busy past the inline wait holds rather than queueing in the background;
   a land approved after its repo turned suspect isn't re-refused.
   **6f built** (2026-10-24): batched land checks
   (`hive/land/batch.rs`). A one-repo land whose repo is busy at `hiveLand` (another land holds its
   lock, or a batch run is under way there) answers `queued_batch` and waits in that repo's queue,
   in `hiveLand` order (`LandState.queued_at`), when batching is on, the folder has a land check, the
   Hive lands to Base, Landing is the coordinator's, and it is neither a fix forward nor approved;
   multi-repo workers always land alone (plan D10). One run per repo drains the queue under its own
   lock (`Q-…`): a lone member lands alone, two or more are merged `--no-ff` in turn onto the target's
   tip in a temporary worktree ("Land <title> (<sha7>) [maiTerm <L>]"), and the chain's tip gets one
   land check (`CHECK_BATCH`, under the **land profile**: the chain holds several workers' work, so
   no one worker's folders are its to write; seeded from its first member's worktree as a lone land
   is). A member whose merge conflicts or merges nothing, or whose own merge (`<merge>^1..<merge>`)
   trips the config rule, leaves and lands alone afterwards (its own step 1, or the card). Pass:
   the target fast-forwards (or compare-and-swaps) to exactly the tip, each member whose merge is
   then in it is logged as `batch_member` with its merge commit (`LandRepo.chain_tip` holds the
   tip; `tested` is the member's merge, so Undo is `revert -m 1`), pushed once, and retired as
   landed with its branch left at its pin. Fail: halves, each rebuilt from the target and checked,
   down to a singleton (plan D11), whose land is refused with the output, then the post-land check
   once per batch. A check that moved its tested commit or timed out fails (bisected); one stopped
   otherwise refuses the set. The target moving before the fast-forward rebuilds the set, three
   times, then holds it, with every set still waiting. A queued check's end reaches the awaiting run
   through `batch::on_check_end`. The run is in memory: `reconcile_in` holds queued and mid-batch
   members, and a member caught mid-batch loses its chain fields so a resumed land starts from its
   pin, never from a merge that sits on other members' work. Cards read "waiting to land in a batch"
   and "batch land check running". **Step 6 is complete.**
7. Shared memory: `autoMemoryDirectory`, index rebuild, Memory view; checkpoints,
   `hiveAnswerWorker`, precedents in Rust storage, the decision log and earned autonomy.
   **7a built** (`731dbd76`): shared memory (`hive/memory/`). `MEMORY.md`'s index is Rust's: one
   writer per Hive (a watcher on `memory/`, debounced 1.5 s, an agent's Write/Edit seen by its own
   hook, the Memory view's commands, and every session start) rebuilds it from each top-level
   file's frontmatter, one line per file (`- [title](file) — description · by`, every `·` in the
   description turned to `-`, so the last segment is always Rust's provenance), newest file first,
   the oldest folded into one `archive-<date>.md` line past Claude's 200 lines or 25 KB. An agent's
   stray line in the index is absorbed when it links a memory file and moved verbatim to
   `unfiled.md` otherwise, `unfiled.md` written before `MEMORY.md` (a crash repeats a line, never
   loses one), and `MEMORY.md` only by compare-and-swap over the text it read. The human's kept block
   is never rewritten by a rebuild: Rust keeps its own copy in `logs/memory.json`, flags drift (Keep
   as is adopts only the block the human was shown; Restore mine), and re-creates it only when the
   fences are gone; over 60 lines or 8 KB the index goes to `MEMORY.generated.md` instead. Who wrote
   each file is Rust's record by content hash (`coordinator`, `#2 title`, `human`, `unknown` for any
   change no tool event explains), never the file's own words. `HiveMemoryView` (Board · Memory in
   the header, Cmd+Shift+Y) reads, edits, deletes and pins files and edits the kept block and the
   unfiled lines. The spike 5 probe (`spike_5_concurrent_memory_probe`) found two real sessions
   choosing one file name overwrite each other, so both briefs tell an agent to pick a name no file
   has yet.
   **7b built** (2026-10-24): checkpoints in Rust, prompt
   routing, `hiveAnswerWorker` and the decision log's first lines. `hive/checkpoints.rs` reads a
   checkpoint (a missing key is its default for the landing mode) and maps a prompt kind to one
   (permission → permissions; question, blocker, completion and a finished turn →
   questions, plan D14); `hive_set_autonomy` saves the checkpoints and `settings.autonomy`
   (`prompt_timeout_secs` 60–3,600, default 300; `daily_digest`), tells the coordinator, and moves each prompt it owns under a checkpoint now
   Ask me to the human, a timed-out one too (`hiveAnswerWorker` also reads the checkpoint at call
   time, so a change racing it records rather than sends). `hive/prompts.rs` routes a worker's permission dialog or AskUserQuestion
   (its PermissionRequest, Notification or AskUserQuestion PreToolUse hook, the screen read 800 ms
   later through `mailink::hive_prompt_view`) and a question blocker on its task (diffed in
   `set_workspace_tasks`) once per key, in memory only (plan D28): to the human when it is outside
   the allowlist (`classify`: only a tool dialog whose row 1 is exactly Yes and whose words name no
   sandbox, rule or outside read, a question with options, a `decision` blocker; the trust and plan
   dialogs, a bare dialog and an `action` blocker are the human's) or its checkpoint is Ask me,
   else to the coordinator with a timeout. Each route is an `asked` line in `logs/decisions.jsonl`
   (`hive/decisions.rs`, append-only, `D-…` ids shared by a decision's lines) and a
   `⟦HIVE PROMPT⟧`/`⟦HIVE QUESTION⟧` to the coordinator, every worker string escaped. A prompt the
   gate let through silently that turns out to be the human's, and a coordinator's that times out,
   send `hive-prompt-notify` to the window and ring the phone (`PENDING_RINGS`); `hive::owns_prompt`
   now answers from the routes (an unrouted prompt is the human's, plan D13). `hiveAnswerWorker`
   re-reads the prompt (a different open id is stale), refuses a taken-over or undelegable one,
   records the coordinator's answer as its recommendation under Ask me without sending anything (plan
   D10), and otherwise answers through the shared responder: a permission's plain Yes, or No (Esc
   when the dialog has no row exactly No; `respond_to_prompt` now takes Esc on a tool dialog as its
   reject, through `permission::permission_key_for`), a question's listed labels, a blocker's option
   or free text (`hive.task` with `expect_asked_at`, then the worker told). A prompt that closes
   unanswered is a `lapsed` line. The phone's `/respond` and the Loom's answer go through
   `mailink::respond_as_human`: refused while the coordinator holds the prompt (plan D12), logged as
   the human's and told to the coordinator after; `hive_take_over` makes one prompt the human's
   alone. maiLink 0.24 serves a held prompt with `owner: "coordinator"`, `respondable:false` and no
   options; when one becomes the human's too (timeout, take-over, Ask me) the WS ticker's hold diff
   sends the tab a `chat_state` and an `attention` frame carrying the card respondable. The doorbell
   asks `owns_prompt` before the 30 s collapse records a tab, so a ring nobody heard never swallows
   the human's next one. **Not yet:** the window's side (the TS gate, "With coordinator", the Autonomy modal and
   `hive-prompt-notify`'s listener are 7c), and precedents (7d) — `precedent` is stored as given.
   **7c built** (2026-10-24): the window's side. The gate is
   `hiveOwnsPromptIn` (`src/lib/hive/model.ts`), the TS twin of `owns_prompt` over the routes
   `stores/hivePrompts.svelte.ts` mirrors from `hive-prompts-changed` (read whole by
   `hive_prompt_routes` when a Hive view mounts); it differs in one way, on purpose: a prompt Rust
   hasn't routed yet (the screen is read 800 ms after the hook) reads as the coordinator's under a
   coordinator checkpoint, and Rust's `hive-prompt-notify` (dispatched as kind `hive-human`, which
   the gate never holds back, a muted tab still silent) tells the human if it was theirs. A route
   Rust made the human's outright (the allowlist's reason, no coordinator) is held too: Claude's
   own permission Notification lands ~6 s after the hook Rust routes on, and the human hears once,
   from Rust; Ask me, a timed-out and a taken-over route still let the window's notice through. The store
   is started once per window by `+layout`, not by the Hive view, so that notice reaches the human
   anywhere. `PromptCard` and `BlockerCard` read a held prompt or worker question as "With
   coordinator · you're told if it isn't answered in N min", rows read-only, with Take over under
   the cards' 1.5 s and double-click guards; since every surface renders those two cards, the
   Loom's Decisions and the corner card read the same, and `overlordStore.answerBlocker` and
   `dismissBlocker` refuse a held worker question too (the phone's answer goes through them, and
   has no take-over yet). `isTabVisible` (agentState, notifications) counts a Hive tab whose column
   the layout shows, on a focused window, as visible (`hiveView.tabColumnOpen`, plan D27, over the
   tabs HiveView publishes from `fitColumns` via `tabsOnScreen`): a column given way on a narrow
   window, or a coordinator squeezed to its strip, is not. The header's
   "Autonomy: N ask you" opens `HiveAutonomyModal` (`hive/autonomy.ts`: six rows, the never-delegated list, the timeout in minutes 1–60, the
   digest), saved by `hive_set_autonomy`. Every blocker the human answers in a Hive (a click, the
   Loom, the phone) reaches Rust's log through `hive_blocker_answered`, called by `answerBlocker`
   after its task write and reachable from no MCP call (plan D16): `record_blocker_answer` reuses
   the route's `asked` line or writes one (a worker's row `questions`, `never` for what the
   allowlist keeps from the coordinator; any other row `other`; a key a later step logged first
   keeps that line's id and category), then `answered` by the human with the coordinator's recorded
   recommendation on a worker's row and the blocker's own on the coordinator's, once per question;
   the route is dropped, and the coordinator hears of a worker's answer. The task write that clears
   the row usually drops the route first, so `blockers_changed_in` remembers a timed-out route it
   dropped (10 min) and `after_timeout` is read from there. The coordinator's message keeps the
   worker's question and option label on their own `The worker’s …` lines, outside maiTerm's
   sentence about the human, so a quote closed inside them can't read as the human speaking.
   Dismiss writes nothing.
   **7d built** (2026-10-24): precedents and the decision
   log's view. `hive/precedents.rs` keeps one JSON file per precedent (temp file and rename, one
   process lock), a Hive's in `<hive>/precedents/`, the global ones in `<app data>/hive/precedents/`
   (`HivePaths::global_precedents`, beside every Hive's root; `bin` and `precedents` can't be Hive
   ids, and the folder is on every agent's denyWrite and Write/Edit denies, plan D25).
   `hiveRecordPrecedent {blocker_id, rule, label?}` takes a decision id or a task id (its latest
   answer by the human), refuses anything the human didn't answer, an `offer`, a second record of one
   decision, a rule that isn't one line of at most 400 characters and any `scope` but `hive`, and
   copies everything but the rule and label from the log. `hivePrecedents {category?, query?}`
   answers the active ones, this Hive's first, at most 20, with `cite_as`, whose wording the rule is,
   the source Hive of a global one, and counts by category; a Hive precedent the human made global
   is offered as its global copy, which from then on is the only live one while it exists (retired
   or not): a citation or override of the Hive's id counts against the copy, the brief counts it
   once, the human's Edit of the Hive's own rewords the copy too, and a second record of the decision
   is refused while the copy exists, even with the Hive's own deleted. `precedent` on `hiveAnswerWorker`, `hiveLand` and `hiveResolve`
   must name an active precedent or the call is refused before anything happens, and `cited` counts
   only what the coordinator decided (a recommendation under Ask me decides nothing). The log folds
   by id (`decisions::fold`): the latest line of each event wins, an `answered` line carrying only
   an `outcome` updates just that, newest first by a decision's latest line. Lands are decisions: the
   coordinator's `hiveLand` under its Landing checkpoint is `answered` (`landing`, key `L-…`, one per
   land, kept while a held land resumes on its pins, new on new pins; `LandState.decision`), each
   card is its own (`card_decision`; category `landing` for Ask me in either mode, `config`; `integration` on lines from before 2026-11-18), the
   human's approval `Land`, a denial `Don't land`, a withdrawal `lapsed`, and the land's
   refusal, hold (a restart's included, written by `reconcile`) or landing is the outcome on both; a
   card replaced when its land resumes says "asked again" only if the log shows it approved.
   `hiveResolve` is the coordinator's `other`.
   `hive_override_decision` (the human's Override…, a note required) appends `overridden` on the
   coordinator's own answered decision, once, counts it against the cited precedent (retired at its
   second), and tells the coordinator with the decision's words on their own lines; the human's own
   Undo of the coordinator's land does the same when the revert lands ("Undone by your human"), on
   the decision its land log line names (`LandLogEntry.decision`: a land resumed on a new pin keeps
   its id under a new decision, so the land id can't say which one landed that repo).
   `brief.md` gains "## Precedents": counts by category and how to check, cite and record, never
   the precedents themselves. Memory gains Decisions and Precedents tabs (`src/lib/hive/decisions.ts`):
   who decided, the precedent and its rule, the outcome, Override… with its note; each precedent
   beside its question and the human's answer, its counters, Edit, Delete and Make global (a copy
   with a new id and fresh counts, never a tool's). **Decided here:** the tabs refetch on a new
   `hive-decisions-changed` (every route change, land outcome, override and precedent write), not on
   `hive-memory-changed`, whose list rebuilds the memory index.
   **7e built** (2026-10-24): earned autonomy, the plan
   checkpoint and the daily digest. `hive/autonomy.rs` counts from the decision log alone: the
   run of the human's `answered` lines in one category whose answer is the coordinator's
   `recommended` (by label, Esc read as No), counted after the human's answer to the latest offer
   for that checkpoint, whatever the answer (not after its filing: answers given while it stood
   would make a No come straight back); a human answer with no recommendation or one not taken ends it, and so does
   an override of a decision citing a precedent of that category. After every human answer (a
   blocker, a routed prompt, a land card's approval or denial) and every override, `review` files
   what is due: at Ask me, five in a row offer the checkpoint to the coordinator; at Coordinator,
   two overrides in a day (after the human answered the last hand-back offer, none answered in
   that day) offer it back. Only `plan`, `questions`, `permissions` and base-mode `landing` are ever offered.
   An offer is maiTerm's own `decision` blocker on the coordinator's "Hive autonomy: <label>" row
   (`fuses::file_row_blocker`, lifted out of the pause's, the tasks store told over
   `mailink-tasks-changed` through the new `HiveWindow::tasks_changed`), one per row while its
   question stands, and an `offer` line (category `offer`, its checkpoint in `extra`, `hand_over`
   or `hand_back` as the outcome until answered). The human's answer reaches it through
   `hive_blocker_answered`: Yes sets the checkpoint (`checkpoints::apply`, through `validate`),
   saves, sends `hive-changed` (`HiveWindow::hive_changed`) and tells the coordinator; a hand-back
   also moves the prompts the coordinator held there to the human (`prompts::flip_to_human`, split
   out of `checkpoints_changed_in`); No changes nothing; either way an outcome line follows.
   `hive/plan.rs`: `hiveProposePlan {summary, workers}` writes `tasks/coordinator/plan.json`
   (Rust's), files "Start these N workers for “goal”?" (Go ahead recommended, or Change it) on the
   "Plan for this Hive" row and logs it under `plan`; a new proposal replaces one waiting (its line
   `lapsed`). Go ahead approves it, anything else declines it. While Plan is Ask me, `register`
   takes the spawn's title from the approved plan under the spawn lock, once each, and the spawn's
   rollback gives it back; reviewers, restarts and waiting launches are exempt. The daily digest
   (`autonomy::digest_due`, an hourly tick started in `lib.rs`) goes into the coordinator's chat
   when the setting is on, a day has passed since the last digest (or the Hive's creation), the
   coordinator decided something alone since, and an agent is in front of its terminal; a `digest`
   line is written only when it was delivered or held. Memory → Decisions lists offers (an open
   one reads as its kind) and digests. The brief says how offers work and, while Plan is Ask me,
   the plan rule. **Decided here:** an offer is "open" while the log has no answer for it AND its
   row still carries that offer's own blocker key, never the row alone: the row is on the
   coordinator's tab, which `updateTasks` can write, so a row it cleared is no answer and a row it
   blocked itself is no offer. An offer whose question left its row unanswered is logged `lapsed`
   (outcome "withdrawn…"), starts no count, holds back no hand-back, and is filed again on the
   NEXT review (not the one that found it: the window clears a row before the human's answer
   reaches Rust). Reviews run one at a time in the process, since an offer's row is written
   before its line. **Step 7 is complete.**
8. Gallery: store and index, `galleryAdd`/`List`/`Get`/`Tag`/`Collect`, thumbnails, the grid
   and detail view; then compare, Iterate/attach, collections, deliver (plain folders only,
   §7.3). The **budget**: recorded spend per paid render, the header total and the
   stop-and-ask blocker (§10.3). The sandbox allowlist extends to each detected generator's host.
   **8a built** (2026-10-24): the store, Rust only
   (`hive/gallery/`). One `Gallery` per Hive (`for_hive`, a process cache by Hive id that refuses
   a Hive whose folder is gone; Hive delete calls `forget` before its disk goes): `files/<id>.<ext>`
   at 0444, `thumbs/`, `trash/`, and `index.sqlite` (WAL, additive migrations only, every
   statement naming its columns, so an index a newer build stamped and widened still opens; a
   newer stamp is never lowered). Assets, parents, tags, collections and the spend ledger
   (integer micro-dollars, `spent_micros` its only total) are tables; ids are `a-`/`c-`/`s-` plus
   12 hex. `ingest::authorize` joins a relative path to the caller's cwd, canonicalizes, checks
   containment by component, opens `O_NOFOLLOW|O_NONBLOCK` (a FIFO can't hang it), re-checks the
   open descriptor's real path (`F_GETPATH`, `/proc/self/fd`; a failure there refuses), and
   refuses the gallery itself, a folder and anything over 8 GiB; `store_file` clones from that
   descriptor with `fclonefileat` (an exclusive create), else `O_EXCL` and a streamed copy, and
   hashes the stored bytes. A clone carries the source's BSD flags, so a flagged source takes the
   copy path and a clone has its flags cleared (a `uchg` file in `files/` could never be deleted). `HiveSettings.gallery` (`output_folders`, `generator_hosts`) round-trips
   with its own `extra`. **Decided here:** emptying the trash moves each file into `trash/`, then
   commits the tombstones (the asset leaves its collections and stops being a cover) and deletes
   the moved files and thumbnails; the next `open` puts back a file whose purge never committed and
   deletes anything else in `trash/`. `children` counts only children out of the trash. `by_sha`
   with no task means the coordinator's own asset, never a human's. An `order` in `collect` names
   the members out of the trash; trashed members keep their places after them. A collection name
   can't pass for a collection id. `purge_trash` takes no folders (the store knows its own).
   **8b built** (2026-10-24): the agent tools, receipts and
   retirement's scratch rule (`hive/gallery/tools.rs`). `galleryAdd`/`List`/`Get`/`Tag` are every
   Hive agent's, `galleryCollect` the coordinator's (also on a worker's settings denies);
   `galleryDeliver` is refused as not yet built. Rust refuses every `gallery*` name to a non-Hive
   tab and to identities that disagree (`refuse_agent_tool`), and they are on both own-tab lists.
   Who files and for which task come from the tab (the worker's `worker.json`, or the
   coordinator), never the arguments. A path is filed only from the caller's own folders: a
   worker's scratch, its `claude-tmp` and its worktrees, or the coordinator's home and
   `claude-tmp`, plus the system temp folders and the human's output folders, a shared root that
   holds the Hive's own folder dropped. Up to 20 items a call; every argument is checked before
   the copy; a store whose row then fails, or that turns out a duplicate of the same task's asset
   (`duplicate: true`, its cost still recorded), is removed. A worker joins an existing collection
   only; the coordinator's `galleryAdd`/`galleryCollect` make one by name. A cost with no path is a
   spend only, and the answer carries the spend against the budget (`over` with the rule; the
   crossing blocker is 8f). Agents never see the trash. `galleryTag`: a worker tags, stars and
   picks, never over a final or rejected; final and rejected are the coordinator's while Finals is
   its checkpoint and the human's under Ask me (setting one or moving one). **Each final or
   rejected the coordinator sets, and each it moves an asset out of, is an `answered` decision (category `finals`, source `gallery`),
   which the human can override, so Finals is now earnable (`autonomy::earnable`) and two
   overrides in a day offer it back**; a hand-over needs the human's finals answers against a
   recommendation, which nothing logs until the human's own tagging (8e). `hive-gallery-changed`
   (`HiveWindow::gallery_changed`) goes once per call. `hiveReport` takes `assets`: an asset filed
   for the worker's task (an earlier incarnation's counts), out of the trash, listed to the
   coordinator as `title (kind): path`. A retiring worker's `scratch/` is removed only when every
   regular file in it hashes to one of its task's assets out of the trash (`retire::scratch_covered`;
   `brief.md` aside, empty folders nothing, a link or unreadable entry or more than 10,000 files or
   20 GB keeps it). Both briefs say how filing, receipts and curating work. The delete sheet counts
   assets and bytes from the index (`Gallery::totals`), no longer the folder. **Decided here:** the
   caller's own `claude-tmp` is a root beside the system temp folders (its own folder, and its
   hiveRun jobs' `TMPDIR`, `claude-tmp/jobs`; the agent's Bash `TMPDIR` is the shared
   `/tmp/claude-<uid>`, §6.7, which the system temp roots cover);
   `recipe.tool` is required whenever a recipe is given; a call whose every item is refused is an
   error, a partly refused one answers each item; `open_cached` reopens a cached handle whose folder
   differs (test Hives reuse ids). Thumbnails (8c) aren't queued yet: assets stay `thumb: pending`
   until 8c's `resume` picks them up.
   **8c built** (2026-10-24): thumbnails, metadata and the `gallery://` scheme
   (`hive/gallery/{thumbs,serve}.rs`, `src/lib/hive/gallery.ts`). A filed asset is queued
   (`thumbs::enqueue`, at most two workers in the process, each asset once); a gallery's first
   open in a process re-queues its `pending` ones, and nothing is queued before setup's `install`
   (tests never thumbnail). `thumbs::plan(kind, tools)` picks the steps: `sips` for an image's
   dimensions where it exists, ffprobe for the rest (turned by the stream's rotation, never an
   audio file's cover art) and duration, QuickLook for images, video, documents and 3D, an ffmpeg
   poster only when QuickLook gave none, a video's strip and an audio file's waveform (white on
   transparent, so the view tints it). sips comes first for images because ffprobe 7.x lists a
   HEIC/HEIF/AVIF's 512x512 tiles as `dependent` streams of their own: where ffprobe has to read an
   image (Linux), a tiled one is probed again with `-show_stream_groups` (only then, since an
   ffprobe before 7.0 refuses it) and its tile grid gives the size, and the ffmpeg poster
   `xstack`s the tiles and crops them, since ffmpeg 7.1 decodes the first tile alone. Outputs land in `.tmp/<id>/` and are renamed into `thumbs/`; a tool that exits 0
   having written nothing is a failure. ffmpeg, ffprobe and sips run under a `job_sandbox::profile`
   (network closed, writes only to that temp folder), with an empty environment and
   `-protocol_whitelist file` on every input; qlmanage runs as it is. `thumb` is the run
   (`ready` when any picture was made, `failed`, `none` when no tool could make one) and `extras`
   says which: `poster`, `strip`, `wave`. The scheme answers
   `gallery://localhost/<hive>/<asset>[/thumb|/strip|/wave]` (Windows: `http://gallery.localhost`)
   only for a Hive **the asking window** holds, by asset id, never a trashed or purged one, with
   `Range` (206/416), `nosniff`, `CSP: sandbox`, an immutable cache on files and `no-store` on
   errors; both CSPs add it to `img-src` and `media-src`. **Decided here:** a video up to 60 s gets
   its strip from ten seeks, not keyframes (a short generated clip is often a single keyframe, so a
   keyframe strip would be one frame and nine black ones); longer ones use keyframes only. Every
   range is capped at 4 MiB, closed or open, and a request with no range gets a whole file only up
   to 256 MiB (else a 416 asking for ranges). A stored type is checked again when served: any
   `text/`, HTML or XML type but SVG goes out as `application/octet-stream`. On Linux there's no
   profile, so the decoders run with the file-only protocol list alone.
   **8d built** (2026-10-24): the gallery view (`hive/gallery/view.rs`,
   `components/hive/gallery/`, `stores/hiveGallery.svelte.ts`, `src/lib/hive/{gallery,galleryFeed}.ts`).
   Board · Gallery · Memory in the header, Cmd+Shift+Y cycling them in that order (the view is a
   String in `hive.view.<workspace>`, so a newer one reads as Board); the gallery takes the board's
   place and the worker columns stay mounted, hidden, as for Memory, and opening a worker column
   goes back to Board (plan D10). The window's commands (`gallery_list` up to 5,000 light rows, the
   trash only when asked; `gallery_get` with the stored path and lineage chips; `gallery_collections`;
   `gallery_add_files`) answer only for a Hive the asking window holds. A drop files as `human` from
   any path, a link as what it points at, never merged as a duplicate, and answers `{assets, refused}`.
   The grid is a virtualized masonry (`masonry`, `visible`) at each asset's aspect ratio, with group
   bands (None, Task, Worker, Day, Collection; an asset in several collections under its first) and
   children folded under a listed parent unless Show variants (`foldVariants`); the filter rail,
   kind tabs and search become Rust's `ListFilter` (`filterToQuery`). `GalleryFeed` fetches only while
   the gallery shows, refetches 150 ms after a burst of `hive-gallery-changed` and flashes what
   arrived for 1.2 s; every event also moves `version`, which refetches the board, whose cards now
   carry their task's newest two assets out of the trash (`WorkerCard.assets`, read only when the
   index exists, so a board read never makes a gallery) in place of the diff line. Following is on
   while a worker works or starts, off once scrolled away from the top, on again at the top or by
   its button. The detail view has `<video>` with ±1/30 s steps, `<audio>` over the waveform, image
   zoom (click, wheel about the pointer, drag to pan), a document's first page with Reveal (paging
   deferred, D9), the recipe as rows with the prompt's Copy, Made by and For linking to the
   worker's column (or the coordinator's), lineage chips, Reveal and Copy path; Star and Pick /
   Final / Reject show disabled until 8e. **Nothing in the gallery launches a stored file**: an
   agent picks its extension (`.bat`, `.vbs`, a macOS `.terminal`), and the default app would run
   it outside the sandbox as the human. Keys act only in `[data-gallery]`, never in a field
   (`galleryKey`), Enter and Space never on a focused button, link or player (theirs), and Space in
   the grid plays the cursor's audio or video; `+layout` passes only app shortcuts on from there.
   A scroll away from the top is stored as the human's choice even when it matches the default,
   so a worker starting later doesn't pull the grid back (`followOnScroll`). Inline assets:
   `get_tab_transcript` (a Hive tab) and `get_task_transcript` give each `galleryAdd` tool turn
   `gallery_assets`, the chips of what that worker's task (or the coordinator, by role) filed from
   2 s before the turn to the next galleryAdd or user turn, at most 120 s on, each claimed once
   (desktop only: the phone's wire is untouched); `ChatColumn` draws them under the step, a click
   opening the gallery at it. Other tool turns don't close a window: Claude Code writes each
   tool_use of a message as its own line, seconds apart, and runs the calls after the last, so the
   asset lands after them (checked on real transcripts). Calls sent together are a batch (a call
   whose window ends at the next galleryAdd with nothing filed yet), its assets shared in order, a
   single-path call taking one (`split_batch`); a single-path call that failed inside a batch can
   shift its neighbour's asset onto it, display only. **Decided here:** chips (`{id, kind, title,
   picture}`, `picture` the poster or the waveform) on cards and turns rather than bare ids, so
   neither draws a picture that 404s; a video plays muted after the pointer rests 400 ms on it
   (hover dwell, not a press, which 8e's pointer drag will want).
   **8e built** (2026-10-24): curation (`hive/gallery/{commands,deliver}.rs`,
   `components/hive/gallery/{GalleryCompare,CollectionsPanel}.svelte`, `src/lib/hive/galleryCurate.ts`).
   The window's commands, each checked against the asking window: `gallery_tag` (any status,
   whatever the checkpoint), `gallery_collect`, `gallery_rename_collection`,
   `gallery_delete_collection` (the grouping only), `gallery_trash`/`gallery_restore`/
   `gallery_empty_trash` (agents have no trash), `gallery_export` (any folder; new files with
   suffixes, or Replace through a hidden temp renamed over the target), `gallery_paths` and
   `gallery_recommendations`. `galleryDeliver` is built: a plain folder's name with an existing
   subpath or an absolute path inside one, canonical, refused when it or any ancestor holds a
   `.git`; the folder is opened `O_DIRECTORY|O_NOFOLLOW` and its descriptor's real path checked
   again, and each file is an exclusive create in it (`fclonefileat`, else `openat O_EXCL`), a
   taken name getting ` (2)` up to 99, at 0644; trashed assets refused (a collection's trashed
   members skipped and counted); a collection without names numbered `01-…`; every delivery and
   export a line in `logs/deliveries.jsonl`. `hiveSpawnWorker {inputs}` (at most 20 asset ids out
   of the trash) lands on `worker.json.inputs`, and each launch's brief lists them under
   "## Inputs from the gallery" with their stored paths (one trashed or gone since says so);
   `hiveMessageWorker {assets}` appends maiTerm's own `[maiTerm] Attached from the gallery:` lines.
   **Finals wired (§7.6):** under Ask me the coordinator's `galleryTag` final/rejected (or a move
   out of one) is no longer refused: it is a `recommended` line on the asset (the newest replaces
   an open one under its decision), the asset keeps its status, tiles and the detail show it, and
   the human's next status change on that asset is the `answered` line against it, so five taken
   in a row offer Finals to the coordinator; at Coordinator, a human change to the coordinator's
   own finals call is an `overridden` line (once per decision), so two in a day offer it back.
   The coordinator is told what its calls came to, in one message per change. The view:
   Cmd/Shift-click selection (`selectWith`), a bulk bar (star, status, tag with `-tag` removing,
   add to collection or a new one, compare, send, export, trash or restore), F and 1/2/3 toggling
   on the selection (or the open or focused asset), C comparing two to four side by side (videos
   synced from the pane last touched, drift past 0.1 s corrected, the first one's sound only;
   audio A/B on X), Iterate (`iterateText`, onto the coordinator's composer, into an empty draft
   or on a new line), Send to worker… (live workers; Board, its column, its composer), tiles
   dragged onto a composer by pointer (`data-composer-drop`, `GALLERY_ATTACH`), the collections
   panel (rename, delete, reorder by pointer drag or Alt+arrows, cover, remove, export, show in
   grid) and Empty the trash with an inline confirmation. **Decided here:** a human pick with no
   recommendation and no coordinator call behind it is the human curating and logs nothing; a
   recommendation the coordinator then decides itself (Finals handed over) is withdrawn
   (`lapsed`), so the human's later change overrides the decision instead of answering it;
   `hiveMessageWorker` still needs text with its assets; a given name without an extension takes
   the stored file's; given names may not repeat in any case. **Fixed in review:** names derived
   from titles are unique within one batch (` (2)`), so Export… with Replace never writes one of
   its own files over another; a delivery refuses a hidden folder below the plain folder, a name on
   §8.1's list at its path under the plain folder (plus `package.json`, `CLAUDE.local.md` and the
   human's `config_paths`, any case: Claude loads a plain folder's `CLAUDE.md` in every Hive
   agent), and Unicode format characters (a bidi override disguises an extension); a git folder of
   the Hive, named or pathed into, gets the worktree-and-land refusal; the descriptor's path is
   held to the target as checked, never re-canonicalized (a folder above it swapped for a link is
   refused); a run that stops partway logs what it wrote; setting the status an asset already has
   answers an open recommendation (the detail's and compare's "Keep …"); and Empty the trash
   confirms the whole trash's count (`gallery_trash_count`), whatever the filters show.
   **8f built** (2026-10-24): the budget and the sandbox for generators (`hive/gallery/budget.rs`,
   `components/hive/GallerySettingsModal.svelte`, `src/lib/hive/budget.ts`). The ledger's integer
   micros are the only total; a `galleryAdd` that records a spend and leaves the total at or past
   the budget files the human's own `action` blocker on a "Hive budget reached" row of the
   coordinator's (`fuses::file_row_blocker`, under the state's lock, so two crossings at once file
   one), once while that row stands, sends the tasks store the rows and tells the coordinator
   (`[maiTerm] Budget reached: …; don't ask again`), unless the coordinator made the spend, whose
   answer says so; the spender's answer carries `over` and "stop paid generation now". Recording is
   never refused. A worker's "may I spend?" is a `decision` blocker whose question starts `Budget:`:
   `prompts::classify` keeps it, and an AskUserQuestion whose question starts so, with the human
   whatever the checkpoints (plan D4). `hive_set_gallery_settings` (the asking window's Hive only)
   checks the budget ($0–$100,000), the output folders (existing, canonical, at most 20, neither
   holding nor inside the Hive or maiTerm's data folder) and the hosts (lowercase DNS names with a
   dot, an optional `*.`, no scheme, port, path, IP literal or localhost, none reaching a repo
   remote, at most 50); a raise that takes the spend from over the budget to under it closes the
   row if it isn't done ("Budget raised by the human to $Z": the card's generic "I've done it" may
   have moved it to Active without a raise) and tells the coordinator what's left, whether or not a
   row was still standing. The header's "Budget: $3.20 of $10.00" (amber at 80%, red
   once reached) opens the sheet, with "· all Hives $X" only when another Hive has spent (plan D26);
   it is the board's `spend` (`HiveBoard.spend`, every Hive's total added by `hive_workers`), which
   refetches on every gallery event and on a budget change. `hiveListWorkers` reports the budget
   too. Both briefs carry the budget, the spend at launch and the `Budget:` rule. Generator hosts
   (plan D2) are filled at `hive_create` from a fresh detection (`create::generator_hosts`:
   the media catalogue's `sandbox_hosts` (`resources/hive/media/catalogue.json`, `hive/media.rs`,
   docs/hive-media.md §4; it replaced the `KNOWN_GENERATOR_HOSTS` table) for each chosen server it
   matches by a provider's `match.own_hosts` url suffix or a name word, plus that server's own url host only when it is under an
   `own_hosts` suffix (the old table's rule, which a test checks against a copy of it; `match.hosts` only recognises) (follow-ups, below), the `/generate` skill as Kie.ai, repo remotes and anything not a public host name dropped), edited
   by the human, offered again by Re-detect (`hive_detect_generator_hosts`), never re-derived at
   launch; a media worker's `allowedDomains` (a role with `generators: true`, never a reviewer)
   is the registries plus them (`settings::worker_domains`, checked again since the state file is
   plain JSON, a remote's host still left out and denied), a code worker's and a reviewer's the
   registries alone, the coordinator's `[]` (plan D20). A role with `generators: true` (image,
   video, audio, edit; never a reviewer) gets each chosen `mcp:<name>` that is a recognised
   generator (`create::is_generator_server`: its url host or a word of its name in the catalogue;
   a stdio entry only by name; **a proxied entry (docs/mcp-proxy.md) only by the upstream URL the
   proxy registry holds for it**, or, for a stdio server maiTerm runs itself, by the catalogue route
   it was set up from (`ProxyServer::upstream_of`, `stdio:<route>`), never its name or its loopback url) copied verbatim from the launching
   account's `.claude.json` into its `mcp.json` (`settings::worker_mcp_config`, fresh at every
   launch, a server the file lacks left out and logged). Any other ticked server (a github, a
   filesystem) is never copied: an MCP server runs in Claude's process, outside the sandbox and
   the gate, with its own whole authority. The crossing counts as open only while the row carries
   maiTerm's own `action` question (a row an agent made or re-blocked gets it filed over), and
   `updateTasks`/`createTasks` refuse an agent's change to the reserved rows ("Hive budget
   reached", "Hive paused: usage limit") or to a standing `Budget:` blocker
   (`tasks/model.ts` `agentTaskWriteRefusal`); every `mcp.json` is written 0600 from its
   first byte (`launch::write_private_json`). **Decided here:** no `HiveWindow::budget_crossed`: the
   window's `tasks_changed` and `deliver` already carry it, and the test window counts both; the
   pause's row writer was already lifted out (7e's `file_row_blocker`); no `gallery_spend` command
   or `spend` in `hive-gallery-changed`, since the board refetches on both; lowering the budget
   below the spend files nothing until the next spend; a raise that still leaves it over keeps the
   row. **Not run:** `hive/probe.rs` `generator_host_probe` (ignored: a listed host is reached, an
   unlisted one refused, and whether a `*.` entry reaches a subdomain is printed). **Step 8 is
   complete.**
9. Done and lifecycle: `hiveFinish` and waking a Done Hive (§11.4), queue state across
   suspend/resume/restart (§6.8), phone polish (Hive tabs already appear as chats; the gallery
   feed later). **Built** (9a–9d, below).
   **9a built** (2026-10-24): queue and lifecycle state across suspend, resume and restart, and
   the status digest. What an agent's next session is owed is `hive/owed.rs`: `OwedClaim`
   replaces `KickoffClaim` (same semantics: in flight per task folder and kind, owed on disk until
   typed), and the coordinator's claims go out in order, kickoff then digest, none past one that
   didn't go and none while another start still delivers the kickoff (`server.rs`
   `deliver_hive_owed`, the kickoff's loop unchanged). The kickoff keeps its own `kickoff.json`;
   the digest is `tasks/coordinator/owed.json` (`Owed {digest, wake}`, String reasons, `extra`
   kept), owed by `resume_workspace` (`resume`), `suspend_tab` on the coordinator (`tab_resume`)
   and startup (`owe_after_restart`, `restart`), never to a Done Hive or a coordinator with no
   session yet, and never by a reload or `/compact`. It is built when claimed
   (`owed::digest_text`, from `board_view` without git and the land cards waiting on the
   coordinator's tab): counts by phase, one escaped line per worker not retired (30, then "and N
   more"), the cards, Paused and the breaker, what happened to runs, and that notices sent while it
   was down may not have reached it. `delivered` clears an entry only if it is still the one
   claimed, so a digest owed again (or 9c's wake text appended) during a delivery isn't lost. A
   Hive suspended when maiTerm stopped is parked again at startup (`queue::park_suspended`, before
   `restart_notices`). Nothing launches into a suspended Hive: `launch_worker` refuses before the
   reservation as `at_reserve` (the waiter keeps waiting with the reason, untold, no backoff) and
   `hiveRestartWorker` refuses with the same words; a resume polls the waiters. The breaker-reset
   poll (4e's "Not yet") is `waiters::poll_all_at`, scheduled once per reset (`next_poll`) when
   `hive_stop_failure` trips the breaker and at startup while one holds (`Fuses::breaker_until`).
   **9b built** (2026-10-25): completion criteria and `hiveFinish` (`hive/finish.rs`). The
   coordinator sets the criteria with `hiveSetCriteria` (1–20, one line of at most 500 characters
   each, no repeats; refused once done), written to `Hive.criteria` through `finish::write_status`
   (`fuses::set_status_with` under the state's lock, saved, a failed save putting the record back,
   then `hive_changed`) and logged to `logs/criteria.jsonl`; `hiveListWorkers` and `brief.md`
   number them, and the invariant rules say Done is `hiveFinish`. `hiveFinish {report}` is refused,
   in this order: done or paused; no criteria; a report whose shape or caps are wrong; any worker
   live or waiting, reviewers included; a job queued or running in the workspace
   (`queue::active_in`); an undo in flight or awaiting the human (a held one doesn't bar Done: it
   can't be withdrawn, and the coordinator may keep the land it held on); a card from the
   coordinator's tab waiting on the human (`HiveWindow::requests_waiting`); a `decision` or
   `action` blocker on any task of the workspace; commits on any non-reviewer worker's branch not
   on its landing target, counted in the Hive folder's repo (`finish::unlanded`, retired workers
   included, a deleted branch counting nothing but a repo maiTerm can't read refusing Done, never
   read as deleted) unless `report.abandoned` names the worker (and
   naming one with nothing unlanded is refused); and every criterion exactly once, each with a
   receipt maiTerm verifies itself, never from agent-writable state: a land from the folded land
   log (landed, not undone, not suspect), a passing run from the run log whose commit is on its
   folder's landing target, a full-sha commit on that target, a file in a Hive folder, a read copy
   or the gallery, an asset in the gallery out of the trash and not rejected. A worker's own
   report is no receipt. On accept maiTerm appends its `FinishRecord` to `logs/finishes.jsonl`
   (the coordinator's summary, how and reasons beside maiTerm's description of each receipt, what
   landed, the final assets, the ledger's spend in micros and what the coordinator decided alone,
   from the decision log), saves `done` with `done_at` without announcing it, re-reads the
   workers, the undos and the queue (a spawn, undo or run racing the call takes Done back, and the
   window, so the human's notice, hears Done only once it is final), and sends `hive.finish` with
   every Hive tab: the window runs `stopStack` and cancels every follow-up and watch script on
   those tabs, best effort, each service that didn't stop (a lease, the pid guard) reported in the
   answer's `failed` with `stopped:false`. In a Done Hive every agent tool but the reads
   (`tools::DONE_TOOLS`) is refused at the dispatcher, as are `galleryTag`/`Collect`/`Deliver`
   (`galleryAdd` still records a spend), and the coordinator's undo re-reads the status once its
   record is on disk (`undo::start`), so one that slipped past the gate is refused, not run; the
   human's own Undo stays theirs. After the answer the
   coordinator is SIGTERMed once idle (3 s, then up to 120 s; `should_exit`), only while still
   done; its tab and shell stay. Every launch in a Done Hive is refused before anything is touched
   (`launch::DONE_REFUSAL`), which `launch.ts` swallows quietly. The header shows Done with its
   time and a Report (`FinishReportModal`, `hive_finish_report`), the Criteria (n) list, and Resume
   while paused; the move to done rings one "Hive done" notice that opens the Hive. **Decided
   here:** the spend is recorded in micros, the ledger's own unit, not cents; the report is
   appended before the status flips (a line left by a failed save is harmless: the Report shows
   only while done) and a concurrent `hiveFinish` of one Hive is refused while one is checked; an
   asset receipt needs only the gallery (step 8's index), and a relative file receipt is read from
   the primary folder; the coordinator withdrawing its own question (its plan row, say) lets Done
   through, since the human's reserved rows are already refused to agents.
   **9c built** (2026-10-25): waking a Done Hive (`hive/finish/wake.rs`). A message from the
   human's composer to a Done Hive's coordinator (`mailink::send_tab_message`, through
   `finish::route_send`) wakes it; nothing an agent, the mesh, the Overlord or a follow-up sends
   goes that way, and attachments are refused until the coordinator is back. `finish::wake` reads
   the coordinator's terminal first: a coordinator still up inside `exit_coordinator`'s wait
   (front `Job`) goes `active`, which keeps it from being ended, and gets the message typed now
   through the delivery gate; a front it can't read refuses. Otherwise the message is owed on
   disk (`owed.wake`, after any earlier one still waiting, joined by a blank line, the two refused
   together over 16,000 characters), the status is saved `active` with `done_at` cleared, a `wake`
   line goes to `logs/finishes.jsonl`, and `hive.relaunch` (now taking the coordinator tab) types
   the builder's line at the empty prompt or mounts the tab. The window hears `active` only once the
   relaunch is accepted: a refusal saves `done` back with its old `done_at`, puts the owed message
   back as it was and logs `wake_failed`, so no second "Hive done" notice rings. A window that was
   asked and never answered (a timeout, a dropped request) may still have typed the line, so that
   leaves the Hive `active` with the message owed and says the relaunch is unconfirmed. A wake and
   `exit_coordinator` take turns per Hive (`wake::Waking`): the exit reads the status and signals
   under the turn, and after a signal keeps it until the agent has left its terminal (10 s at
   most, after which a wake that finds the agent still there refuses for a moment), so a wake never
   types into a dying agent, and the exit never reads the `active` of a wake whose delivery is then
   refused and rolled back (it ends the agent as before). While a wake's relaunch hasn't reached
   its session start (an in-memory mark, three minutes at most, ended as `coordinator_claims` reads
   `owed.json` under its lock), a further message joins `owed.wake` instead of taking the ordinary
   path, which would type it, or `/maiterm init`, ahead of the first; while that start is typing
   the wake, a message is refused for a moment. The
   coordinator's session start claims the wake after its kickoff and digest:
   `[maiTerm] Your human has woken this Hive, which was Done since <local time>. Their message:`,
   then the human's words `frame_escape`d with their line breaks kept. The composer reads "This
   Hive is done. Send a message to wake it." while done, and the send's note says the coordinator
   resumes and gets it once it's up (`loom/model.ts` `sentNote`). **Decided here:** one wake of a
   Hive at a time (a second, from the phone, waits for the first and then joins it rather than
   relaunching twice); a slash command (`/name` then a space or the end, as the column reads one:
   its model and effort pickers) never wakes a Hive, since inside maiTerm's frame it would be
   words, not a command, while a message that opens with a path does; a held direct delivery
   counts as delivered (the agent is there to take it), and a refused one leaves the Hive Done.
   **Object-store defences built** (2026-10-25, a hardening pass, not a step): a review of 9b
   reproduced (git 2.54) a worker making `merge-base --is-ancestor C main` say yes for a commit
   that never landed, by a crafted `objects/info/commit-graph` or by overwriting main's tip loose
   object with a body naming C as parent, and so getting it past `hiveFinish` as a receipt. The
   human kept the shared store; the defences: (D1) every worker's and reviewer's `denyWrite` and
   Write/Edit deny rules add `<common>/objects/info`, `<common>/objects/pack` and
   `<common>/shallow` beside `config`, `hooks` and `info` (a commit writes loose objects only; the
   auto-maintenance it starts fails on `pack` with a warning, accepted rather than setting
   `gc.auto` in the worker's env; a `git add` of a file over `core.bigFileThreshold`, 512 MB,
   streams into a pack and fails). (D2) maiTerm's verifying git (`git::verify_in`/`verifying`:
   `core.commitGraph=false`, `core.multiPackIndex=false`, `GIT_NO_REPLACE_OBJECTS`, a graft file
   that can't exist, no env alternates) for Done's receipts and unlanded counts, every land-engine
   call (`land::git::lgit`, merges included, not only the ancestry checks), the reviewer's pins
   (`worktree::builder_tips`), the worker report's commit checks and the delete preview's counts.
   (D3) a `commits` receipt, and a `checks` receipt's run commit, must also be, or be an ancestor
   of, a `base_after` the folded land log records for that folder (a land, batch member or
   integration land, not undone, not suspect). Git only picks that landed commit; the proof is
   maiTerm's own walk down from it (`git::verified_ancestry`): each commit is read by `cat-file
   --batch` and hashed in Rust (SHA-1 or SHA-256 by the id's length) BEFORE the parents it names
   are followed, until the receipt is reached (capped at 200,000 commits and the walk timeout).
   No range git computes is hashed instead: `rev-list C..T` treats everything under C as
   uninteresting from objects it never checks, so a forged fork point naming C as a parent (a
   cycle) hid from it (review, reproduced in Done's tests). A mismatch refuses with "the objects
   don't verify … run `git fsck`"; a walk that ends without the receipt is "not in anything
   landed".
   (D4) a `files` receipt is refused under any `.git`, anywhere in the Hive's folder but the
   gallery's `files/` (`wt.noindex/` read copies and worktrees included: a read copy names the
   folder path to use instead), the global precedents and the hook folder; in a git folder it must
   be a blob at `refs/heads/<landing target>:<path>` (it needn't be on disk, so a file landed on
   an integration branch counts), in a plain folder or the gallery a file on disk. (D5)
   `hiveSetCriteria` takes `hiveFinish`'s per-Hive turn, so criteria never change under a finish
   being checked. A hostile worker can still corrupt objects in the human's repo; `git fsck` shows
   it. **Decided here:** a commit an undo reverted still proves a criterion when a later land not
   undone contains it (the plan's rule, by ancestry); the walk takes the oldest recorded landed
   commit that holds the receipt (the shortest path).
   **9d built** (2026-10-25): phone polish, maiLink **0.25** (`docs/mailink-protocol.md`). Every
   `Chat` and `ChatDetail` carries `hive` (`hive/phone.rs`, `null` off a Hive): the Hive's id,
   workspace and name, the tab's role, the Hive's status, the coordinator's goal and, while done,
   `doneAt` and the last finish's summary as `report`, and a worker's badge, slug, title and phase,
   every agent-written string `one_line`d. It is read under the state's lock and then off the disk
   with the lock let go, one `list_workers` per Hive per build (the doorbell's summaries are
   untouched); `phone::revision` moves on `emit_workers_changed`, `AppWindow::hive_changed` and
   `fuses::announce`, and the WS ticker turns a move into `chats_changed`. A paired phone's
   `POST /message` to a Done coordinator takes the desktop's route (`finish::route_send`, before
   the terminal check) into `finish::wake(.., BY_PHONE)`: `held` / `hive_wake` with an `hw-` id
   while it relaunches, `delivered` / `woke:"hive"` to a coordinator still up, `unreachable` /
   `hive` with the refusal's words (images included). `/wake` and the send's auto-wake on a Hive
   agent whose agent is gone answer `hive_done` (a Done coordinator) or `hive`, never a generic
   resume, even with a resume command stored; a live unregistered one still gets `init`. The
   coordinator-held prompt (`owner`, `respondable:false`) was step 7b's (0.24). A Hive's finish
   rings the existing `idle_done`. **Decided here:** only a paired phone wakes a Hive: the dev
   token, which any local agent can read, gets `403` on `/message` to a Done coordinator, as on
   the other routes that stand for the human; a phone message joins a wake still relaunching (the
   desktop's rule); `hive_tabs` takes the state's `RwLock`, not `&AppData`, so the disk is never
   read under the lock; a worker tab no record names still says it is a Hive's (role and status,
   no badge); retired workers' transcripts and the gallery feed stay off the phone (§10.7).
   **Step 9 is complete, and with it the §16 build.**
   **Follow-ups after the build** (2026-10-25, from the 8f review): the usage-limit pause row is
   now treated like the budget row. Its open question is recognised only by maiTerm's own `action`
   blocker (`fuses::pause_question_open`, the question's prefix held as a constant and used when
   filing), never by the title. A pause files over whatever an agent left on that row, a limit on
   a Hive already paused files again if the row no longer carries maiTerm's question (otherwise
   nothing is asked twice), and a resume closes any Blocked row of that title. Resume, the digest,
   `hiveFinish`'s refusal and the header read the Hive's status, never the row. An agent's
   `deleteTasks` (handled only in the window's store; the MCP call has no Rust write path) refuses
   the reserved rows and a row standing on a `Budget:` question (`tasks/model.ts`
   `agentTaskDeleteRefusal`); the human's deletes are untouched. A ticked MCP server that isn't a
   recognised generator (a github, a filesystem) adds no generator host. One recognised by name
   alone adds the table's hosts but not its own url host, since a name doesn't vouch for the host
   it points at and the MCP traffic itself runs in Claude's process, outside the sandbox. Done's
   tests now commit on a per-test clock (`finish/tests.rs` `CLOCK`), not the wall clock, so a
   test's commits, ids and date order are the same on every run. The one recorded failure of
   `a_forged_edge_under_the_receipt_lands_nothing` didn't reproduce, and its assertions now carry
   the error they saw.
   **First live test fixes** (2026-10-25; the dev app's Claude account was logged out, so no agent
   ran). *A failed turn:* Claude sends `StopFailure` instead of `Stop` (`error` from a fixed list,
   `authentication_failed`, `billing_error`, `overloaded`, …, Claude's words in
   `last_assistant_message`; read out of 2.1.310), and `normalize_hook_event` had no arm for it, so
   the tab stayed Active and its column said "Working…" for good. It is now the end of the turn for
   every tab: the session goes Stopped, `agent-hook-stop` carries `error`, the store notes
   `failure` and ChatColumn says the turn failed. Local tabs get it from the global http hooks too
   (`NEWER_HOOK_EVENTS`, gated like PreModelSwitch). For a Hive tab a kind other than `rate_limit`
   goes to `hive/turn_failure.rs`: the human sees it on the agent's card or column (the board's
   `turn_failures`, from `logs/turn_failures.json`), once per kind per agent until a turn of that
   agent ends well, and the coordinator is told of a worker's. An account failure (logged out,
   billing, on hold, verification, org, cloud credentials) fails every agent on that account, so it
   **pauses the Hive** with the human's own question on a reserved "Hive paused: Claude account" row
   (`PauseCause::Account`), and a running worker goes `failed` with that reason: nothing can burn a
   spawn on the dead account until the human resumes. The Create sheet warns, without blocking,
   when `claude auth status --json` for the account the agents will run under answers
   `loggedIn: false` (a token or key it can't vouch for warns nothing). *A quiet worker*
   (2026-11-05, `hive/quiet.rs`): the coordinator wakes only when maiTerm types into it, so a worker
   that ended its turn waiting for something that never came stalled the whole Hive (a reviewer
   and its coordinator sat 19 h). A worker's Stop or SessionStart arms a 10-minute check that any
   later activity event cancels (`Notification` doesn't count: Claude's idle nudge follows every
   Stop). It tells the coordinator once per quiet spell, quoting `last_assistant_message`. It only
   tells when the worker is still `running`, its task has no blocker (a question keeps a worker
   `running`, and a nudge would invite the coordinator to decide what is the human's), no run of
   its own is open or has a result on its way, and no prompt of its is routed. A paused Hive defers
   the check rather than ending it. A Stop whose `background_tasks` or `session_crons` aren't empty
   doesn't arm it, because the session wakes itself. Memory only: after a restart the relaunch's
   SessionStart arms it again. *A granted host that never arrived* (2026-11-14): a sandbox reads
   its hosts at launch, so a host the coordinator allows reaches a running worker only once it is
   relaunched, and the coordinator, told to do that "at a good point", didn't. The grant records
   the hosts on the worker (`worker.json` `hosts_awaited`, emptied by its next launch), and the
   worker's next Stop with no run of its own on its way tells the coordinator, once, to relaunch
   it now (`quiet::tell_of_owed_relaunch`). maiTerm doesn't relaunch it itself: a worker keeps
   working after its sandbox blocker is filed, and a stop ends its turn and its runs. *On the board:* the header's pill for an active Hive used to pulse a
   green "Running" whenever the Hive was on, so both stalls looked like work. It now says what is
   happening (`activity.ts` `hivePulse`):
   - **Working** pulses only while an agent is busy or a run is open.
   - **Waiting on you** when nothing works but something waits on the human.
   - **Stalled?** names the quiet workers.
   - **Idle** otherwise.

   An idle running worker's card says "Waiting on its run" while a run of its own is open
   (`WorkerCard.open_runs`, refreshed when a run is queued and when it ends). Past 10 minutes with
   nothing on its way, the card reads an amber "Quiet · 19h · no report" (`quietActivity`), and its
   crew segment is outlined amber. *Delete:* the memory folder
   is work and stays in place under the Hive's folder unless its own box is ticked, and the sheet
   lists what goes (the decision log, run history, this Hive's precedents, the other logs, launch
   records, the coordinator's home). *Header:* Pause (`hive_pause`, `Hive.paused_by = "human"`; no
   worker starts or relaunches, running agents finish, the coordinator is told; every Hive delivery
   to its agents is held in memory until Resume (`deliver::end_pause_hold`), all but the pause notice
   itself, and the resume notice goes first. A worker's run results are the exception: they stay
   on disk in its `pending_runs` while paused and go out at Resume (`run::deliver_after_resume`),
   because a restart while paused drops what memory held (2026-11-04: a reviewer never got its
   `cargo test` result and sat idle 19 h); a usage-limit or account pause holds nothing, so its
   notices still reach the coordinator. A second pause cause doesn't relabel an open account pause)
   beside Resume, and Settings: the autonomy, run queue and
   budget sheets, and read-only what was fixed at Create. `Hive.paused_by` (String) words the
   header, the digest and Done's refusal by cause. *Claude 2.1.310's startup notices:* a
   `Write(path)` rule is never matched by Claude's file checks, only `Edit(path)` is, for every
   editing tool (in 2.1.308–310 alike), so the Write duplicates are gone and every file rule is an
   Edit rule (`settings::FILE_RULE_TOOL`); spike 10's blocking Write deny sat beside its Edit twin.
   The `*` in `Bash(git -C * diff)` spans a verb as well as an option, and
   `git -C <copy> grep -O<cmd> -e diff` matched it and ran `<cmd>`; the gate now lets the
   coordinator's git run only reading verbs, refuses `grep -O`/`--open-files-in-pager` for every
   agent and `--bare` where roots are repos (it read a worker's worktree as a git dir). git takes
   any unambiguous prefix of a long option (`grep --op=<cmd>` ran `<cmd>`), so every refused option
   is refused by any `--` prefix of it too (`gate::is_refused_long_opt`). StopFailure reaches maiTerm
   from ssh tabs' hooks and the maiterm-tab mod as well; a Hive tab's own copy is acted on ahead of
   the mod dedup, and a reload moves a tab's failed-turn notice to its new id. *Phone:*
   "Keep this Hive's agents off the phone" on the Create sheet (`HiveSettings.keep_off_phone`) makes
   every Hive tab `mailink_excluded` as it is made, the coordinator before its launch.
   **Second live test fixes** (2026-10-25; the coordinator ran, no worker could start). *Memory
   pressure:* every spawn was refused "Throttled · memory pressure" on a 128 GB Mac at kernel
   level 1 with `memory_pressure` reporting 68% free, because the free % came from sysinfo 0.33's
   `available_memory`, which on macOS subtracts the compressor from free + inactive + purgeable (a
   steady 11%). On macOS the kernel's `kern.memorystatus_vm_pressure_level` alone now gates (2
   holds, 4 is critical); macOS's free % is `kern.memorystatus_level`, the figure `memory_pressure`
   prints, recorded only; free % gates (25%, 10%) only where no level exists (`pressure::gate_of`).
   The run queue reads the same `gate_of`. *The throttle on the board:* the board's headroom carries
   `throttled`/`throttle_critical`, the header says "Throttled · memory pressure" with a Tooltip,
   and the digest says it too. A spawn refused for pressure alone (`reserve` now names pressure
   last, so `fuses::is_throttle_refusal` means nothing else stood in the way) takes nothing back:
   the worker is filed as **waiting** with the refusal as its reason, the same machinery as a
   waiter refused at reserve (`Refusal { at_reserve, throttled }`: no backoff, untold), and the
   tool answers `state: "waiting", throttled` and tells the coordinator not to spawn it again. One
   watch (`waiters::poll_when_memory_frees`, deduplicated by `pressure::Watch`) samples every 5 s
   only while something was refused (or a board showed the throttle) and, on the gate opening,
   refetches every Hive's board, polls every Hive's waiters and tells the coordinator of each Hive
   whose worker was refused; a restart refused for pressure joins it and says so. The watch is in
   memory, so after a maiTerm restart the coordinator's session start polls its Hive
   (`waiters::on_coordinator_start`; not app setup, when no window can take a launch yet): still
   held, the refusal re-arms the watch; eased, the held waiter launches and the coordinator is told. *Inherited
   account env:* a dev maiTerm started from a prod tab inherited `CLAUDE_CONFIG_DIR=<prod>/accounts/
   claude/<id>`, so the coordinator ran under a root holding none of the trust maiTerm wrote and
   sat at the trust dialog, and a `/login` in a plain dev tab went into the prod root. At startup
   maiTerm removes a config-root variable it sets per tab (`CLAUDE_CONFIG_DIR`) when it came from
   a maiTerm tab (`MAITERM_TAB_ID`/`MAITERM_AUTH` set) or names any maiTerm's managed root
   (`accounts::scrub_inherited_account_env`); a root the user exported themselves stays, since
   unset means "leave Claude Code alone" (docs/login.md §5) and managed tabs set their own. Every
   Hive launch line now sets `CLAUDE_CONFIG_DIR` to the root a plain tab's `claude` gets (the
   managed account's, else the one the user exported and the scrub kept,
   `accounts::user_claude_root`) (`launch::account_set`), so a Hive
   never bills another account than the human's tabs, from `launch::launch_config_root`, the one resolution the trust write
   and check (which now require the launch's own `.claude.json` to hold the entry), the Create
   sheet's trust read and its login check use. `Ctx.preflight` takes the preferences for that.
   With no such root the line never unsets the variable (a first cut did): maiTerm only knows a
   `CLAUDE_CONFIG_DIR` that was in its own env at startup, so with maiTerm opened from the Dock
   and the shell rc exporting one, plain tabs run under the rc's root while an unset Hive ran as
   `~/.claude`'s account. Instead `launch::config_guard` prefixes the line with an `sh -c` check:
   a `CLAUDE_CONFIG_DIR` in the tab's shell, set at all, prints one maiTerm line naming it and how
   to fix it (managed accounts, or start maiTerm with it) and nothing after it runs, setup
   included. The login check removes it then (`launch::check_env`), matching the only root such a
   launch runs under. A throttled spawn asks for the memory watch only after `file_waiting` filed
   its row: asked at the refusal, a running watch could see the gate open and poll in between,
   skip the rowless waiter, and end.
   *An expired login:* `claude auth status --json` reports `loggedIn: true` whenever a token is
   stored (2.1.310's `authStatus`); a subscription login whose refresh token Claude found dead
   (stored as "") shows only in the text form, `Login: Expired — log in again`, so the sheet's
   check asks `--text` too for a `claude.ai` login (`create::expired_verdict`). *Minor:* the
   sheet shows "Measuring this computer…" and "Finding the folder you were working in…" until the
   preflight answers; the default Primary prefers each tab's live OSC 7 folder on this machine
   (the frontend sends `live_cwds`) over Rust's lagging `last_cwd`; a board fetch racing a delete
   logs at info.
   **Third live test fixes** (2026-10-25; the whole Hive ran end to end with real agents but
   needed two workarounds). *Trust:* a worker's launch checked repo trust in every root
   `Homes::real()` lists, `~/.claude.json` included, while the sheet and the launch read only the
   managed account's, so a spawn was refused for a repo the sheet called trusted. The check now
   reads the launch's own root alone (`launch::check_worker_trust`), and its refusal says which
   account and that the human runs `claude` once in their own repo folder in a maiTerm tab under
   it, never in a copy; the coordinator's brief says such a refusal is the human's, as an action
   blocker. Running `claude` in the workspace's shell, the sheet's old remedy, used up the fresh
   shell a Hive replaces, so the sheet offers **Trust it** (`hive_trust_repo`, §6.6) and says to
   use another tab otherwise. maiTerm's own folders (home, scratch) are still trusted in every
   root. *Wake after a webview reload:* the follow-ups' prompt marks are the webview's, gone after
   a reload, and an idle prompt never marks again, so a Hive relaunch (`relaunchAgent`) now goes
   on without one when no command began and no key was pressed since the reload
   (`followUps/model.ts` `promptEvidence`); the shell's own line probe still decides, as
   docs/follow-ups.md §6.2 requires. *The human's checkout:* Claude 2.1.310 makes a
   `.claude/.cc-writes` staging folder (its atomic writes) in the project root, which for a
   worktree is the main repo, from its own process when the Bash sandbox starts; no sandbox or
   permission rule holds Claude's own process, and the folder is empty and harmless, so it is
   accepted. What a worker's tools and Bash could do there is closed: each Hive checkout's
   `.claude/` and `.mcp.json` are on every worker's and reviewer's `denyWrite` and Edit denies by
   name, existing or not. A land or batch check no longer seeds an ignored entry the config rule
   lists (the defaults, the human's `config_paths`, a `package.json`). *Land checks as receipts:*
   a folder's land check that is plain words, and that none of the human's queued commands
   already matches, is runnable through `hiveRun` (`run::land_check_commands`, no needs), listed
   in both briefs; it stays off the gate's list, so a shell run is still free, and only the
   `hiveRun` pass is a `checks` receipt. *Blocker answers:* `BlockerCard` read `task.id` after the
   answer's await, when the answered card had unmounted; it reads it first. *Minor:* a land, undo
   or override notice the coordinator's tab refuses (no agent there) is owed
   (`owed::owe_notice`, `owed.json` `notices`, at most 40) and goes out at its next session start
   after the digest and before a wake message; an Undo of a land a Done Hive's report counted
   marks Done stale (`Hive.done_stale`, a String, cleared by the next finish), shown as "Done · a
   land it relied on was undone" and waking nothing; Settings shows while Done (Pause doesn't);
   the delete sheet lists only agents in front of their terminals ("None running") and the
   gallery's folder under Kept while it stays; the resume notice and every delivery the Pause held
   go in one at a time (`deliver::resume_then_release`, `in_release_turn`, 1.5 s apart).
   **First real-use fixes** (2026-10-26; the human's first Hive on a real project, maiMarketing,
   in the installed build). *The coordinator is a normal agent tab* (Darryl's decision): it
   refused a Chrome tab he linked to it ("refuses mcp__maiterm__browser* calls in 'don't ask'
   permission mode") and its gate refused everyday shell work, so it now launches with every
   setting source, the account's MCP servers and no sandbox, tool list or permission mode of
   maiTerm's; Rust refuses it only the Overlord's tools; its gate refuses only a push, a remote
   and a merged pull request; its human's global hooks' copies of its events are dropped
   (`hive::duplicate_hook_copy`). §7.1 has the launch and what it trades; workers and reviewers
   are as contained as before. *Workers' dependencies:* `pnpm install` failed in every worktree
   ("Allow writes to `.vscode` directories inside Hive worktrees' node_modules…"). Claude's sandbox
   denies `.vscode`, `.idea`, `.claude/commands|agents` and git hooks at any depth under a session's
   cwd, after every allow (read out of 2.1.310: `<cwd>/**/.vscode/**`), and nothing but turning its
   filesystem rules off (`filesystem.disabled`) exempts a subtree, so a worker's own install can't
   be fixed by a setting. Instead (`hive/deps.rs`): the Create sheet fills each git folder's setup
   from its lockfile (`pnpm install --frozen-lockfile`, `npm ci`, `yarn install --frozen-lockfile`
   or `--immutable` under Berry, `bun install --frozen-lockfile`, `uv sync --frozen`, `poetry
   install`; one per ecosystem; Cargo needs none), shown and editable, and setup runs at spawn as
   before (unsandboxed, Base's code, never a reviewer's). Mid-run, each folder's install is a
   queued command of its own (`deps::install_commands`, like the land checks, never over a human's
   entry), on the worker's gate list so its shell points it at `hiveRun`; any install job (told
   by the words that run as much as by the entry they matched, so a human's broad `pnpm` entry
   still installs, `deps::is_install`) keeps every package cache in **the worker's own cache
   folder** (`wt.noindex/<worker>/deps-cache`, `deps::cache_env`: each manager's variable plus
   the XDG ones), never the human's, which is all it may write beyond the worktree. The security
   review found why: package caches hold code that runs unpacked and unchecked (pnpm's `dlx`
   bins, uv's tool environments, yarn's and bun's unpacked packages), so a job that wrote the
   human's would run code as the human at their next `pnpm dlx` or `uvx`. A manager that ignored
   the variables would write `~`, which the profile refuses: it fails, never escapes
   (`real_pnpm_install_probe` runs pnpm 11 with `HOME` unwritable). Setup uses the same folder,
   so a reinstall finds setup's store, and maiTerm empties it first, since setup runs unsandboxed
   and must never read a cache a job wrote. Poetry's venv goes in the worktree, uv downloads no
   interpreter. The land config rule now lists `.vscode/**`, `.idea/**`, `.pnpmfile.cjs`,
   `.yarnrc(.yml)` and `.npmrc` at any depth, so editor and installer config a worker commits
   comes to the human. An install job reaches the package registries through `registry_proxy`: a CONNECT proxy on loopback that tunnels to a granted
   registry on 443 only, for a per-job token in the proxy url, closed when the job ends. Seatbelt
   names no host, so the job's profile opens only the proxy's port and the host is checked there:
   the worker's registries plus yarn's, minus every git remote's host, so a job still reaches no
   remote. A job's profile is drawn from the worker's lists, which now deny `.vscode` and `.idea`
   at each worktree's top only, so an install writes them inside `node_modules` and never the
   worktree's own (`an_install_job_writes_node_modules_config_and_reaches_only_the_registry_proxy`
   runs it under `sandbox-exec`; `real_pnpm_install_probe`, ignored, installed a real package
   through the proxy). Workers' briefs say the setup ran and how to reinstall; reviewers', whose
   copies get no setup, say their installs were queued as they started and to wait for the
   results (or install through `hiveRun` if one failed).
10. New goal (§11.5). **Backend built** (2026-10-31): `hive/new_goal.rs` (`hive_new_goal_preview`,
   `hive_new_goal`, `hive_ask_queen_to_land`), `Hive.chapters` and `HiveChapter`, `WorkerRecord.chapter` and
   `SessionEntry.chapter`, `worker::current_workers` under `finish::check` and the board, `tools::free_slug`,
   `launch::last_session_in` in `prepare_coordinator`, the new-goal kickoff, Earlier goals in `brief.md`,
   `finish::wake_with_notice`, `deliver::drop_pause_holds`, and the delete sheet keeping a chapter's set-aside
   memory unless Memory is ticked. **Decided here:** task folders stay in `tasks/` (badges, retired chats) and the
   chapter is a number on each record, never a move; the old goal's archive is copies plus what only it owned
   (`owed.json`, `plan.json`, set-aside memory); retire runs before the record is saved, so a failure leaves a
   Done or paused Hive on its old goal; Ask the queen to land wakes a Done Hive to `active` (it can't land while
   done) and reaches a paused one past the Pause. **Not yet:** the old goal's open blockers on the queen's own rows
   stay on the board (the criteria row is replaced by her next `hiveSetCriteria`); not tried live.
11. A worker runs its app and looks at it (§6.7, §6.8). **Built** (2026-10-31): `hive/serve.rs`
   (`hiveRun {serve: true}` and `{stop}`, `hiveFetch`, `hiveScreenshot`, the coordinator's
   `hiveApproveServe`), `Job.serve` and the `serve` pool, the 30-minute idle stop
   (`queue::idle_serves`, `BY_IDLE`), the served app's port, `PORT`/`HOST` and `{port}` in
   `queue::prepare_in`, `logs/serve-approvals.jsonl`. Tests: the port rule (another worker's, another
   Hive's, an unserved run, an unbooked or maiTerm port), the readiness wait against a server that
   comes up late, fetch bounds, framing and unfollowed redirects, the Chrome line, discovery, the
   queen's standing answers and asks, the scratch write refusing links; `probe_a_real_screenshot_of_a_local_page`
   (ignored) took a real screenshot and showed the page's request to another local port never left
   Chrome. **Not yet:** tried live with a real worker; the human's Hive settings show no list of the
   queen's serve approvals and nothing revokes one but a later refusal.
   **A job listening beyond loopback is stopped** (review of `fbad7a4a`, older than serve): a job's
   profile (`localhost:<port>` rules) filters the port only, so a server could bind `0.0.0.0`, `[::]`
   or the LAN address on its booked port and a connection to the LAN address was accepted. Seatbelt
   can't express loopback-only, so the queue's ticker, on **every** pass, runs one `lsof` over every
   running job's booked ports (service copies included, not only served apps), and `hiveFetch` and
   `hiveScreenshot` look again before each use (`job_sandbox::wide_listeners`). A TCP listener or UDP
   socket on a booked port at a non-loopback address stops that job (`BY_EXPOSED`), told "it listened
   beyond this computer (`<addr>`), so maiTerm stopped it: serve on 127.0.0.1, with HOST, which
   maiTerm sets"; a queued entry's own env can no longer override a served app's `HOST=127.0.0.1`.
   What's left: a job can be reached from the network for up to one tick (5 s) before it is stopped,
   and a listener of another process of this user on the same port at another address stops the job
   too (the conservative side).
