# Bridges across windows

Designed 2026-12-26, built 2026-12-29 (all of §8), tried live in the dev app with an agent in each of
two windows. Released in v3.28.1. Darryl: "I like to keep them separate, but sometimes a
bridge to another window would be nice to achieve."

**Goal:** a 1:1 Agent Bridge between two running agents in different windows. Windows stay
separate in every other way: meshes, linked meshes, tasks and the Overlord remain per window.

## 1. Why a bridge was one window until then

(How it was, kept because it explains the shape of the rest.)

It follows from where the state lives. It is not a safety rule. Each window is its own webview
with its own stores (docs/mesh-workspace.md §17), and `agentBridge.svelte.ts` looks up both tabs
in its own window. The human's approval is what guards who can message whom, and that doesn't
depend on windows.

What already worked across windows:

- **The saved pairing is in Rust**, on each tab (`Tab.agent_bridge`). But `set_tab_agent_bridge`
  writes one tab, and only in the calling window.
- **Agent session events reach every window** (`emit_dual` broadcasts). A page that reloads asks
  Rust only about its own tabs, so a window's knowledge of other windows' agents is not reliable.
  Rust's is (`get_live_agent_sessions` takes any tab ids).
- **Rust can ask a given window to do something and wait for the answer** (`mailink/rpc.rs`,
  `request_on`).

What broke a cross-window pair:

| Where | What it does |
|---|---|
| `rehydrate` (load, and after every move into a window) | clears a pairing whose partner isn't in this window |
| `sendFromTab` | closes the bridge when the partner isn't found in this window |
| `releaseTabs` (`windowMove.ts`) | closes the bridge when one end moves to another window |
| `remapTab` (tab reload gives a new id) | can't repoint a partner in another window |
| `close_window` | cleans up `mesh_links`, not bridges |

## 2. Two parts, very different in size

**Part A, fork across windows (small).** "Fork" copies the other agent into a new pane beside the
caller, so the resulting bridge is inside ONE window and everything after the fork works as it does
now. Only reading the target is new: its window runs `forkTarget` and returns the result. It
doesn't reach the original agent, only a copy with its conversation so far.

**Part B, connect two running agents (medium).** This is the one the request is about: §3 to §7.

## 3. The pairing: Rust decides

`Tab.agent_bridge` stays the record, with no new fields. `src-tauri/src/agent_bridge.rs` is its only
writer, each change one write under the state lock, both ends together:

- `bridge_connect` refuses if either side's partner is no longer the expected one, and closes the
  bridges it replaces. This is the check an approved card needs, and two windows can't both win.
- `bridge_disconnect(tab)` clears that tab's end, whoever it names by now, and every end naming it.
- A tab reload repoints the partner inside `carry_tab_state_on_reload`, in the same write.
- `bridge_note` saves turn counts and session ids, never the pairing.

The calling window gets what changed for its tabs as the command's answer; the others get
`agent-bridge-changed`. Same-window bridges use the same commands, so there is one path to keep right.

**A window's map is a memory and can fall behind** (for one, the other end
closed while a tab was reloading). The first review found four ways, all with one cause: nothing brought the
two back together, and a connect compared the stale memory with the record, so every retry was refused.
So `sync` re-reads the record after a refused connect and a reload. A failed save is logged, never
reported as "nothing was done".

**What a window knows about a partner elsewhere is only what it was last told.** Every way a tab leaves
the panes for good closes its bridge and tells the other end (`release`: a tab, a split pane, a
workspace, a window, the archive), but a rename tells nobody. So whatever names the partner or relies on
it (a card, the picker, a send, `getBridgedAgent`) calls `refreshPartner` first. A new way for a tab to
leave needs the `release` hook.

**Archiving closes the bridge** (2026-12-29). An archived tab used to keep it asleep until the next
restart. Five review findings came from that one rule: a partner paired with another meanwhile, a window
not told, a closed bridge coming back on restore. It has no agent, so it is closed like any other.

Known and left: disconnecting a tab in the moment it is itself being reloaded is undone by the reload.
The bridge shows again and can be closed again.

- **Load:** a pairing is an orphan only if the partner exists in NO window. Rust answers that.
- **Moving a tab or workspace** keeps its bridge, and what was still queued for it goes along. The
  partner hears of the move while the tab is still listed in the window it is leaving, so where a
  partner is comes from the window Rust names, never from "do I still list it".
- **Closing a window** closes bridges into it, and the surviving agents are told.
- **Duplicating a window** still drops the copies' bridges, as now.

An older build opened on this state clears such a pair at load. Nothing else is lost.

## 4. Delivery: the recipient's window types it

The sender's window hands the message to Rust, which checks that the two are paired and passes it
to the recipient's window. That window puts it through its normal queue (`agentDelivery`), with
the usual guards for dialogs, drafts and typing.

**Why not type it from Rust.** `deliver_or_hold` can reach any tab, but it refuses a tab whose agent
isn't running, where a bridge must wait for it to resume. It drops a held message after 30
minutes. And it is a second queue: a mesh message and a bridge message to one tab would have no
common order.

Rules:

- **Only the recipient's window has a delivery slot for that tab.** Since session events are
  broadcast, a slot made in the wrong window would have no terminal and would retry every 1.5 s.
- **The envelope is written in the recipient's window**, which knows whether that tab is on a mesh.
  The sender's name and folder travel with the message, supplied by the sender's window and never
  by the agent. The turn count works as today.
- **A slow window must not cause doubles.** Rust keeps the message under an id, and the recipient's
  window must claim that id before queuing it. After 15 s unclaimed, Rust withdraws it, and the
  sender is told plainly that it was NOT delivered and can send again. A claimed message is never
  withdrawn. A claim is refused if the two are no longer bridged, so a message can't arrive from an
  agent its recipient was already told has gone.
- **Its own event** (`agent-bridge-request`), never `claude-code-tool`, which any agent can reach by naming a tool.
- As today, a queued message is lost if maiTerm quits.

## 5. "Is the partner still there?"

`isBridgedToLivePartner` means "the partner's tab is in this window". It becomes "the partner's tab
exists in any window". Each caller, for a partner in another window:

| Caller | Answer |
|---|---|
| `sendToBridgedAgent` dispatch | yes. Otherwise a mesh member's plain reply would silently go to its mesh |
| Request cards (`livePartner`, `tabName`) | yes, with the name from Rust, or the card would say "a closed tab" |
| Picker | yes, so its "this closes the bridge with …" line stays true |
| `getBridgedAgent` | yes, with the partner's window added |
| Tab strip's ⇄ icon | already shows. The tooltip adds the window, and clicking may go there later |
| `blocker.run_in` (`resolveRunIn`, `isPeerOf`) | **no** in this version: refused with a sentence. Run acts through this window's terminals |
| `HiveView` | not reached, see §7 |

## 6. What the human sees

- **Picker:** this window's agents first, as now. Other windows' agents come below under their
  window's name, so nobody bridges across by accident. The list comes from Rust, and only while the
  picker is open (walking every tab on each event was a real slowdown once).
- **Request card:** the title names the other window, and an effect line says "These two agents are
  in different windows." It stays in the asking agent's window and on the phone, as now.
- **`bridgeWith`** accepts a tab in any window. An unnamed window goes by its active workspace's
  name, as in the "Move to Window" menu.
- **Phone:** no wire change. The card is words it already draws.

## 7. Left out

- **Meshes, linked meshes, the Overlord, tasks:** per window, on purpose.
- **A Hive's coordinator:** its bridge stays in one window for now. Its partner's words get extra
  quoting that depends on knowing both ends, and that deserves its own review.
- **Running a card's command in a partner's tab in another window** (§5).

## 8. How it was tested

`agent_bridge.rs` and `agentBridge.test.ts` hold the rules: two approvals racing for one tab, a reload
on each side, an end moved out, a window closed, archived ends, a message withdrawn and then claimed
late. Live, with two real agents: bridge through the picker and through an approved `bridgeWith`, a
question and its answer, a tab reload, a window reload, each end moved to the other window and back,
a disconnect, a fork across windows, and a window frozen for 20 s (the sender told at 15 s, nothing
typed when it thawed, the retry delivered once), a bridged tab's workspace moved there and back, one end
archived and restored, and the window holding one end closed.

Not tried live: ssh agents.
