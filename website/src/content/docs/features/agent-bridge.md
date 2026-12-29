---
title: Agent Bridge
description: Connect two running agent sessions so they can collaborate directly — while you stay the one making the calls.
---

Agent Bridge connects two running agent sessions so they can talk to each other directly — say one in your local project and another SSH'd into a related service. The two sides can be any supported agents, so a **Claude Code** and a **Codex** can bridge across runtimes just as easily as two of the same. Instead of you copy-pasting context back and forth between two agents, you bridge them once and they collaborate: one asks the other questions, requests research, or shares context, and the replies arrive as new turns in each session. You watch the whole exchange, and you stay the one making the decisions.

:::tip[Need more than two?]
A bridge connects exactly two agents. To let *every* named agent in a workspace message any other by role, turn the workspace into a [Mesh Workspace](/features/mesh-workspace/) — the N:M generalization of a bridge, with topics, loop control, and a cockpit.
:::

## When to use it

Agent Bridge shines whenever two projects need to talk:

- **A client and its API** — your frontend agent asks the backend agent about an endpoint's exact shape instead of guessing.
- **Local and remote** — bridge a local agent session to one running over SSH on the server it deploys to, so each can answer the other's questions about the live environment.
- **A library and its consumer** — the app-side agent asks the library-side agent how a function is meant to be called, and the library-side agent learns how it's actually used in the wild.

Two related codebases, two agents that each know their own half deeply — Agent Bridge lets them fill in each other's blind spots without you playing messenger.

## Bridging two agents

From a terminal tab running an agent, press `Cmd+Shift+L` — or **right-click the tab** in the tab strip and choose **Create Agent Bridge…** — to open the **Agent Bridge** picker. Because the entry lives on the tab's own menu, you can bridge a **background** agent without switching to it first. Pick another running agent session, in this window or another, and the two are bridged. This window's agents come first, then each other window's under a heading with its name (*In another window: …*), the most recently active first in each. A search box filters by tab name, workspace, window or working directory — so finding the right peer stays quick even with a fleet of agents running.

The picker offers two modes:

- **Fork into new pane** — maiTerm forks the chosen session into a split pane right beside your current one. The fork inherits the target session's full context but runs as an isolated peer, so reaching out to it never disturbs the original. You end up with both sides of the bridge side by side, ready to interact with each. Claude Code sessions fork through Claude's own session fork; Codex sessions fork through `codex fork`, which is new in v2.2.0 and lightly travelled — try it before you depend on it. A runtime with no fork of its own isn't offered as a fork target.
- **Connect existing tab** *(the default)* — link two already-running agent tabs directly, with no fork and no new pane. This works for any pairing, including across runtimes (Claude Code ↔ Codex). It's idempotent: re-selecting your current partner repairs a broken link in place. A tab already bridged to someone else can be picked too, and its row says what that costs: *Bridged with …. Connecting closes that bridge.*

A tab holds one bridge at a time, so if yours has one already, the picker says that connecting or forking closes it. A tab in a live bridge isn't offered for forking.

There's also an optional **purpose** field. Describe the peer for your own agent — what it's an expert on, how it should be used — and that context is handed to your agent so it knows what the bridge is for instead of firing off questions blindly.

### An agent can ask for one

An agent can ask for a bridge too, with the `bridgeWith` tool — to connect with another agent's tab, in its own window or another, or to fork it into a new tab beside itself. It doesn't happen on the agent's say-so. Like a [mesh](/features/mesh-workspace/) change, it only files a request: a card in the [Loom's Decisions](/features/loom/#decisions) and in maiLink on your paired device, in maiTerm's own words, and nothing happens until you click **Approve**. maiLink has no bridge picker, so this is also how you set up a bridge while you're away from the desk: tell an agent to bridge itself, and approve its card.

If either side has a bridge already, the new one replaces it: the card names each bridge that closes, and approving it swaps them. When the other agent is in another window, the card names that window. As in the picker, a tab in a live bridge isn't forked. If the bridges have changed by the time you approve, nothing is done and the agent has to ask again. When the agent to be forked is over SSH, the copy runs on that host, and the card says so and shows the ssh command it will run through. See [what agents can change, and what they ask](/features/agents/#organising-tabs-meshes-and-maiterm).

An agent can close its own bridge at once with `disconnectBridge`, because that only takes away who can message whom. Its partner is told, if it's running. A message still queued at that moment may not arrive.

## How the agents talk

Once bridged, each agent reaches the other through the `sendToBridgedAgent` MCP tool. Messaging is **asynchronous**: a message is injected as a real prompt turn in the recipient's pane, the recipient works on it, and its reply comes back later as a new turn in the sender's pane.

Because every message lands as a visible turn in a real terminal, **you see the entire conversation as it happens** — and you can step in at any point. Hit `Esc` to interrupt either side, just like any agent session.

## Across windows

The two agents don't have to be in the same window. Keep a client's project in one window and your own in another, and bridge an agent in each. Messages work the same way, and you watch each side in its own window. A fork of an agent in another window opens beside yours, in your window; if that agent's tab hasn't been opened since maiTerm started, open it once first.

- **Moving a tab or a workspace to another window keeps its bridges.** Two exceptions close instead when only one side moves: a bridge with a [Hive](/features/hive/)'s Queen, and a fork that is still starting.
- **A message never arrives late because a window was stuck.** If the other window doesn't take it within 15 seconds, it's withdrawn, and the sending agent is told it was not delivered and can send it again.

Only bridges cross windows. A [mesh](/features/mesh-workspace/) and its links stay inside one, and a Hive's Queen is bridged only with an agent in its own window.

## Everyone knows their role

The agents are kept fully aware of the situation they're in:

- **They know they're talking to a peer, not to you.** maiTerm stamps each message with the sender's identity — tab, workspace, and working directory — pulled from its own session registry. An agent can't fake being the human operator, so the recipient always knows a message came from a peer agent.
- **They know you're still in charge.** Rather than letting the calling agent interrogate its new peer unprompted, the opener tells it to check in with you first — summarize what the peer offers, propose a few things it could ask — and wait for your direction before reaching out. You remain the decision-maker the agents defer to.

## A tab can be bridged *and* on a mesh

The two aren't alternatives. A tab can hold a 1:1 bridge and sit on a [mesh workspace](/features/mesh-workspace/) at the same time — which happens by default the moment you fork a peer beside a mesh member — and maiTerm routes each message by what the sender actually asked for rather than by which system the sender belongs to:

- A message naming a **recipient** (and optionally a topic) goes to the mesh.
- A **bare** message goes to the live bridge if there is one, and to the mesh otherwise.
- A recipient naming the **bridge partner** goes over the bridge — unless that name also resolves to a mesh peer, in which case the mesh wins, because a mesh send that quietly arrived over a bridge loses its topic, its loop control and its place in the cockpit.

Each message says how to answer it, so an agent never has to work this out: a bridge envelope delivered to a mesh member tells it to reply with no recipient, while its mesh envelopes say the opposite. Underneath, a tab in both has **one** delivery queue rather than two systems taking turns at the same terminal, so a bridge disconnecting can't drop messages the mesh had waiting.

## Bridges survive restarts

A bridge is durable. The pairing is saved on both tabs, so it survives quitting and reopening maiTerm. On the next launch the bridge is rebuilt automatically, and because an agent can pick up a fresh session id when it auto-resumes, maiTerm re-binds the pair instead of dropping the link. If one side ends its session, the bridge is suspended rather than torn down — when that agent resumes, it reconnects. What removes a bridge for good is an explicit disconnect, a new bridge that replaces it, or either tab being closed or [archived](/features/terminal/#archive-and-restore), on its own or with its pane, workspace or window. The other agent is told, if it's running. Restoring an archived tab doesn't bring its bridge back.

An agent's claim to its own tab comes back with it: a tab names itself on every request its agent makes, so a restarted or resumed session is bound without anyone typing anything. Addressing a peer speaks under your tab's name into someone else's session, so it's one of the few tools that needs a *stated* identity rather than a deduced one — if `sendToBridgedAgent` ever refuses on those grounds (a shell that inherited another tab's environment, say), run `/maiterm init` in that session once and retry. See [acting as the right tab](/features/agents/#acting-as-the-right-tab).

Bridged tabs show a small ⇄ badge in the tab bar so you can see which sessions are paired at a glance. Hover it for the partner's name, and its window when that's another one. To break a bridge, right-click the tab and choose **Disconnect Agent Bridge** — the same tab menu that offers **Create Agent Bridge…**.

:::note
Agent Bridge is part of maiTerm's [agent integration](/features/agents/). It needs a supported agent (Claude Code, Codex or Antigravity) running in both tabs, and works over SSH through the same reverse-tunnel MCP bridge that powers the rest of the integration.
:::
