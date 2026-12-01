/**
 * Phone actions that must run in THIS window's webview (docs/mailink-protocol.md §13).
 *
 * The Overlord engine is a per-window frontend store, so a phone dismissing an escalation or
 * approving a proposal reaches Rust, which emits `mailink-frontend-request` to the owning
 * window; this answers it through the same oneshot map the MCP tool path uses
 * (`claudeCodeRespond`). Deliberately its OWN event and its OWN dispatcher — not a case in the
 * `claude-code-tool` switch — because `tools/call` does not validate tool names, so a verb
 * reachable from that switch is reachable by every agent over MCP, and these act with the
 * human's authority.
 *
 * Every branch MUST respond, even on a thrown error: an unanswered request leaves the phone
 * waiting the full timeout and then told "not confirmed" for an action that in fact failed.
 */
import * as commands from '$lib/tauri/commands';
import { overlordStore } from '$lib/stores/overlord.svelte';
import { tasksStore } from '$lib/stores/tasks.svelte';
import { workspacesStore } from '$lib/stores/workspaces.svelte';
import { autoContinueStore } from '$lib/stores/autoContinue.svelte';
import { looksGood, sendBack } from '$lib/stores/taskCheck';
import { agentStateStore } from '$lib/stores/agentState.svelte';
import { isStripHidden } from '$lib/workspace/hiddenTabs';
import type { Tab, Workspace } from '$lib/tauri/types';
import { error as logError } from '@tauri-apps/plugin-log';

export interface MailinkRequest {
  request_id: string;
  verb: string;
  args: Record<string, unknown>;
}

function findTab(tabId: string): { ws: Workspace; tab: Tab } | null {
  for (const ws of workspacesStore.workspaces) {
    for (const pane of ws.panes) {
      const tab = pane.tabs.find((t) => t.id === tabId);
      if (tab) return { ws, tab };
    }
  }
  return null;
}

/** What the phone's auto-continue writes answer with: the state after the call. */
function queueState(tabId: string) {
  const { on, stopAfter } = workspacesStore.autoContinueOf(tabId);
  return { autoContinue: on, stopAfter, queueNote: autoContinueStore.reasonFor(tabId) };
}

export async function handleMailinkRequest(req: MailinkRequest): Promise<void> {
  const { request_id, verb } = req;
  const a = (req.args ?? {}) as Record<string, string | number[] | undefined>;
  let result: unknown;
  try {
    switch (verb) {
      case 'tasks.start': {
        // The board's "Do it": lane AND notice. Deliberately NOT reachable from the plain
        // status patch — an agent marking its own row Active must never type a "please pick
        // this up" notice at itself. `told` says what actually reached the agent.
        if (typeof a.id !== 'string') result = { error: 'id is required' };
        else {
          const r = await overlordStore.startTask(a.id);
          // `started: false` means the row was gone by the time this window handled the
          // request — the route resolved it moments earlier. Reported as a REFUSAL rather
          // than a result, because `told: 'nobody'` is otherwise identical to a genuine
          // start of an unassigned row and a client reading `told` would show success.
          if (!r.started) result = { error: 'that task no longer exists' };
          else if (r.told !== 'nobody') result = r;
          else {
            // `nobody` has three causes with three different remedies, and a client that
            // renders one sentence for all of them tells someone to retry a thing that will
            // never work. Said in words rather than as a fourth enum value: the distinction is
            // known here, `reason` already exists in the envelope, and a client that ignores it
            // still behaves correctly — where a new enum member costs every client a branch
            // and an exhaustiveness check forever. (The maiLink agent's argument.)
            const tab = tasksStore.findAnywhere(a.id)?.task.tab_id ?? null;
            const reason = !tab
              ? 'nobody is carrying this task — claim it to a tab and the button means something'
              : overlordStore.isExemptTab(tab)
                ? 'that tab is exempt from the supervisor, so nothing will ever relay this — send it a message yourself'
                : 'the tab could not be reached just then, and there is no supervisor available to relay it';
            result = { ...r, reason };
          }
        }
        break;
      }
      case 'tasks.answer': {
        // v0.13: the phone answers a task's blocker (docs/tasks.md §3.1). Same verb as the
        // desktop's BlockerCard, human-only for the same reason as tasks.start. The phone has
        // no freshness pause of its own, so askedAt is its whole stale guard, and required.
        const opt = (req.args ?? {}).option;
        const text = (req.args ?? {}).text;
        // v0.26: the options ticked on a pick-several question.
        const many = (req.args ?? {}).options;
        if (typeof a.id !== 'string' || typeof a.askedAt !== 'string') {
          result = { error: 'id and askedAt are required' };
        } else if (opt !== undefined && opt !== null && typeof opt !== 'number') {
          result = { error: 'option must be a number' };
        } else if (many !== undefined && many !== null && !(Array.isArray(many) && many.every((i) => typeof i === 'number'))) {
          result = { error: 'options must be an array of numbers' };
        } else {
          const r = await overlordStore.answerBlocker(a.id, {
            asked_at: a.askedAt,
            option: typeof opt === 'number' ? opt : undefined,
            options: Array.isArray(many) ? (many as number[]) : undefined,
            text: typeof text === 'string' ? text : undefined,
          });
          // A refusal (stale, no longer blocked, a bad option) is the §13.4 envelope's
          // `accepted:false` with the sentence as `reason`, like every other refusal. Returned as
          // a result it read as accepted, and a client following the envelope rule showed a stale
          // answer as delivered.
          result = r.answered ? r : { error: r.detail ?? 'That answer was not accepted.' };
        }
        break;
      }
      case 'tasks.check': {
        // v0.35: the phone's Looks good / Needs changes on a Done row awaiting the human's check
        // (docs/tasks-run-order.md §6.5). The same code as the panel's strip.
        const ok = (req.args ?? {}).ok;
        const note = (req.args ?? {}).note;
        if (typeof a.id !== 'string' || typeof ok !== 'boolean') {
          result = { error: 'id and ok are required' };
        } else if (!ok && (typeof note !== 'string' || !note.trim())) {
          result = { error: 'note is required when ok is false' };
        } else {
          const r = ok ? looksGood(a.id) : await sendBack(a.id, note as string);
          result = r.ok ? { told: r.told ?? null, place: r.place ?? null } : { error: r.error };
        }
        break;
      }
      case 'tasks.dismiss': {
        // v0.17: the phone's "Already handled in the tab" — the desktop BlockerCard's Dismiss.
        // Nothing is typed to the agent; the task goes back to Active with a note saying the
        // human handled it. askedAt is the stale guard, as for an answer.
        if (typeof a.id !== 'string' || typeof a.askedAt !== 'string') {
          result = { error: 'id and askedAt are required' };
        } else {
          const r = overlordStore.dismissBlocker(a.id, a.askedAt);
          result = r.dismissed ? r : { error: r.detail ?? 'That was not dismissed.' };
        }
        break;
      }
      case 'tasks.run': {
        // v0.27: the phone's Run on an action card (docs/tasks.md §3.1.2). askedAt is the stale
        // guard, as for an answer; a tab it opens opens in the background, behind the human's work.
        if (typeof a.id !== 'string' || typeof a.askedAt !== 'string') {
          result = { error: 'id and askedAt are required' };
        } else {
          const r = await overlordStore.runBlockerCommand(a.id, a.askedAt, 'phone');
          result = r.ran ? { ran: r.where } : { error: r.detail };
        }
        break;
      }
      case 'autoContinue.set':
      case 'autoContinue.stopAfter': {
        // v0.32 (docs/mailink-protocol.md §13.6): the tasks panel's switch and stop line, from
        // the phone. Rust checked the tab already; this re-checks at the moment it acts, against
        // this window's own copy, as the engine does.
        const tabId = a.tabId;
        const tab = typeof tabId === 'string' ? findTab(tabId) : null;
        if (typeof tabId !== 'string' || !tab) result = { error: 'That tab is not in this window.' };
        else if (isStripHidden(tab.tab)) result = { error: 'Auto-continue is for the tabs in the strip, not a Hive agent or a stack service.' };
        else if (tab.ws.suspended) result = { error: "That tab's workspace is suspended. Resume it first." };
        else if (verb === 'autoContinue.set') {
          const on = (req.args ?? {}).on;
          if (typeof on !== 'boolean') result = { error: 'on must be true or false' };
          else {
            // The panel's own rule: switched on at an idle agent, the first task starts now.
            const agentIdle = agentStateStore.getState(tabId)?.state === 'idle';
            await autoContinueStore.setOn(tabId, on, agentIdle);
            result = { ...queueState(tabId), agentIdle };
          }
        } else {
          const taskId = (req.args ?? {}).taskId ?? null;
          if (taskId !== null && typeof taskId !== 'string') result = { error: 'taskId must be a string or null' };
          else if (taskId && !tasksStore.forWorkspace(tab.ws.id).some((t) => t.id === taskId && t.tab_id === tabId)) {
            result = { error: "That task isn't one of this tab's." };
          } else {
            await autoContinueStore.setStopAfter(tabId, taskId);
            result = queueState(tabId);
          }
        }
        break;
      }
      case 'overlord.dismissEscalation': {
        if (typeof a.id !== 'string') result = { error: 'id is required' };
        else { overlordStore.dismissEscalation(a.id); result = { ok: true }; }
        break;
      }
      case 'overlord.approveProposal': {
        // 'started' | 'stale' | 'permission' — a proposal is a snapshot; stale is an outcome, not an error.
        if (typeof a.id !== 'string') result = { error: 'id is required' };
        else result = { outcome: overlordStore.approveProposal(a.id) };
        break;
      }
      case 'overlord.dismissProposal': {
        if (typeof a.id !== 'string') result = { error: 'id is required' };
        else { overlordStore.dismissProposal(a.id); result = { ok: true }; }
        break;
      }
      case 'overlord.resolveRuleChanges': {
        if (typeof a.batchId !== 'string') result = { error: 'batchId is required' };
        else {
          overlordStore.resolveRuleChanges(a.batchId, Array.isArray(a.approvedIdx) ? a.approvedIdx : []);
          result = { ok: true };
        }
        break;
      }
      case 'overlord.driveTab': {
        if (typeof a.tabId !== 'string' || typeof a.text !== 'string' || !a.text) result = { error: 'tabId and text are required' };
        else result = await overlordStore.driveTab(a.tabId, a.kind === 'slash' ? 'slash' : 'process', a.text);
        break;
      }
      case 'overlord.fireRule': {
        if (typeof a.tabId !== 'string' || typeof a.ruleId !== 'string') result = { error: 'tabId and ruleId are required' };
        else result = await overlordStore.fireRule(a.tabId, a.ruleId);
        break;
      }
      // Asked by `hooks_handler`, never the phone: Claude's PreCompact hook is waiting on this.
      case 'overlord.prepareIdleCompaction': {
        const deadline = (req.args ?? {}).deadline;
        if (typeof a.tabId !== 'string' || typeof deadline !== 'number') result = { error: 'tabId and deadline are required' };
        else result = await overlordStore.prepareIdleCompaction(a.tabId, deadline);
        break;
      }
      case 'overlord.recoverTab': {
        if (typeof a.tabId !== 'string') result = { error: 'tabId is required' };
        else result = await overlordStore.recoverTab(a.tabId);
        break;
      }
      // Move project (docs/relocate.md): Rust's relocate_project, not the phone, asks these —
      // this is the one channel that reaches a window's webview and waits for its answer.
      case 'relocate.suspend': {
        const { roots, session, fold, agent_roots } = (req.args ?? {}) as { roots?: unknown; session?: unknown; fold?: unknown; agent_roots?: unknown };
        const strings = (v: unknown): v is string[] => Array.isArray(v) && v.every((r) => typeof r === 'string');
        if (!strings(roots) || typeof session !== 'string') {
          result = { error: 'roots and session are required' };
        } else {
          const { suspendUnder } = await import('$lib/stores/relocate.svelte');
          result = await suspendUnder(roots, session, fold !== false, strings(agent_roots) ? agent_roots : []);
        }
        break;
      }
      case 'relocate.abort': {
        if (typeof a.session !== 'string') result = { error: 'session is required' };
        else {
          const { abortSession } = await import('$lib/stores/relocate.svelte');
          result = abortSession(a.session);
        }
        break;
      }
      case 'relocate.apply': {
        const { applyPatch } = await import('$lib/stores/relocate.svelte');
        result = applyPatch(req.args as Parameters<typeof applyPatch>[0]);
        break;
      }
      default:
        result = { error: `Unknown maiLink request: ${verb}` };
    }
  } catch (err) {
    logError(`maiLink request ${verb} failed: ${err}`);
    result = { error: String(err) };
  }
  try {
    await commands.claudeCodeRespond(request_id, result);
  } catch (err) {
    logError(`maiLink request ${verb}: respond failed: ${err}`);
  }
}
