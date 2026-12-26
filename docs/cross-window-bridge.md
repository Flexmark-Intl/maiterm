# Bridges across windows (design only)

2026-12-26. Design only, nothing is built. Darryl: "I like to keep them separate, but sometimes a
bridge to another window would be nice to achieve."

**Goal:** a 1:1 Agent Bridge between two running agents in different windows. Windows stay
separate in every other way: meshes, linked meshes, tasks and the Overlord remain per window.

## 1. Why a bridge is one window today

It follows from where the state lives. It is not a safety rule. Each window is its own webview
with its own stores (docs/mesh-workspace.md §17), and `agentBridge.svelte.ts` looks up both tabs
in its own window. The human's approval is what guards who can message whom, and that doesn't
depend on windows.

What already works across windows:

- **The saved pairing is in Rust**, on each tab (`Tab.agent_bridge`). But `set_tab_agent_bridge`
  writes one tab, and only in the calling window.
- **Agent session events reach every window** (`emit_dual` broadcasts). A page that reloads asks
  Rust only about its own tabs, so a window's knowledge of other windows' agents is not reliable.
  Rust's is (`get_live_agent_sessions` takes any tab ids).
- **Rust can ask a given window to do something and wait for the answer** (`mailink/rpc.rs`,
  `request_on`).

What breaks a cross-window pair today:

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

`Tab.agent_bridge` stays the record, with no new fields. Three commands replace the per-tab write
for connecting and closing, each one write under the state lock, both ends together:

- `bridge_connect(caller, target, expected partners)`: refuses if either side's partner is no
  longer the expected one, and closes the bridges it replaces. This is the check an approved card
  needs, and two windows can't both win.
- `bridge_disconnect(tab)`: clears both ends.
- `bridge_remap(old, new)`: repoints the partner after a tab reload.

Each then sends `agent-bridge-changed` to the windows that own the tabs, and their stores update
from it. Same-window bridges use the same commands, so there is one path to keep right.

- **Load:** a pairing is an orphan only if the partner exists in NO window. Rust answers that.
- **Moving a tab or workspace** keeps its bridge, including pairs that today are closed by the move.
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
  withdrawn.
- **Its own event**, never `claude-code-tool`, which any agent can reach by naming a tool.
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

## 8. Order of work

1. **Rust owns the pairing** (§3), same-window behaviour unchanged. Worth having alone: bridges stop
   being closed when one end moves, once step 2 can deliver to them. Until then a move still closes
   them.
2. **Delivery across windows** (§4) and the partner check (§5).
3. **Picker, card and `bridgeWith`** (§6). Nothing can create such a bridge before this step.
4. **Part A**, fork across windows.

Tests that matter: two approvals racing for one tab; a tab reload on each side; one end moved out
and back; the other window closed; a restart where one window loads long before the other; an
unclaimed message withdrawn, then claimed late (must fail); a mesh member replying to a partner in
another window. Then once live in the dev app with two windows.

Existing docs that say "one window" (docs/agent-requests.md, `bridgeWith`'s description) stay as
they are until step 3 ships, because they describe what is built.
