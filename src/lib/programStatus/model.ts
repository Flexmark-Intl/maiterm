/** Pure helpers for OSC 7501 Program Status Protocol UI, rollups, and notifications.
 *  No Svelte runes or stores here so every rule is directly unit-testable. */

import type { WorkspaceAgentState } from '$lib/agents/types';
import type { Osc7501BlockedKind, Osc7501State } from '$lib/tauri/commands';

export interface ProgramTabStatus {
  ptyId: string;
  state: Osc7501State;
  kind?: Osc7501BlockedKind;
  progress?: number;
  app?: string;
  title?: string;
  msg?: string;
  id?: string;
  activeCount: number;
  updatedAt: number;
  /** True once the human has viewed the tab while in a terminal state (`done` / `error` / `idle`). */
  read: boolean;
}

export function isTerminalProgramState(state: Osc7501State): boolean {
  return state === 'done' || state === 'error' || state === 'idle';
}

export function blockedKindLabel(kind?: Osc7501BlockedKind): string {
  switch (kind) {
    case 'permission': return 'Needs approval';
    case 'question': return 'Question';
    case 'auth': return 'Needs sign-in';
    default: return 'Waiting for input';
  }
}

export function programStateShortLabel(s: ProgramTabStatus): string {
  switch (s.state) {
    case 'blocked':
      return blockedKindLabel(s.kind);
    case 'error':
      return 'Failed';
    case 'working':
      return s.progress !== undefined ? `Working (${s.progress}%)` : 'Working';
    case 'done':
      return s.read ? 'Finished (seen)' : 'Finished';
    case 'idle':
      return s.read ? 'Idle (seen)' : 'Idle';
  }
}

/** Human-readable tooltip for the tab strip indicator. */
export function programStatusTooltip(s: ProgramTabStatus): string {
  const who = s.app || 'Program';
  const stateText = programStateShortLabel(s);
  const detail = s.msg || s.title;
  const multi = s.activeCount > 1 ? ` (+${s.activeCount - 1} more)` : '';
  return detail
    ? `${who}: ${stateText} — ${detail}${multi}`
    : `${who}: ${stateText}${multi}`;
}

/** One-line preview string for Loom rows and cards. */
export function programStatusDetail(s: ProgramTabStatus): string | null {
  if (s.title && s.msg && s.title !== s.msg) return `${s.title} — ${s.msg}`;
  return s.msg || s.title || null;
}

/** Dedup fingerprint for notifications so progress-only updates while blocked don't re-notify. */
export function notificationKey(s: Pick<ProgramTabStatus, 'state' | 'kind' | 'app' | 'title' | 'msg'>): string {
  return `${s.state}|${s.kind ?? ''}|${s.app ?? ''}|${s.title ?? ''}|${s.msg ?? ''}`;
}

export interface ProgramNotification {
  title: string;
  body: string;
  type: 'info' | 'success' | 'error';
  /** If true, notify even when the tab is currently on-screen? No — blocked can still
   *  notify when window is unfocused (handled by dispatch), while done/error only notify
   *  when the tab is not currently visible. */
  onlyWhenHidden: boolean;
}

/** Build a toast/OS notification payload for an OSC 7501 state transition, or null if silent. */
export function buildProgramNotification(
  s: ProgramTabStatus,
  tabName: string,
): ProgramNotification | null {
  const who = s.app || tabName || 'Program';
  const detail = s.msg || s.title;

  if (s.state === 'blocked') {
    const title = s.kind === 'permission'
      ? `${who} needs approval`
      : s.kind === 'question'
        ? `${who} has a question`
        : s.kind === 'auth'
          ? `${who} needs sign-in`
          : `${who} is waiting`;
    const body = detail || `"${tabName}" is waiting for input`;
    return { title, body, type: 'info', onlyWhenHidden: true };
  }

  if (s.state === 'error') {
    return {
      title: `${who} failed`,
      body: detail || `"${tabName}" reported an error`,
      type: 'error',
      onlyWhenHidden: true,
    };
  }

  if (s.state === 'done') {
    return {
      title: `${who} finished`,
      body: detail || `"${tabName}" finished`,
      type: 'success',
      onlyWhenHidden: true,
    };
  }

  return null;
}

/** Combine workspace-level tabState (triggers/agent permission) with OSC 7501 blocked/error states. */
export function combineWorkspaceTabState(
  base: 'alert' | 'question' | null,
  programs: readonly (ProgramTabStatus | undefined)[],
): 'alert' | 'question' | null {
  if (base === 'alert') return 'alert';
  let hasQuestion = base === 'question';
  for (const p of programs) {
    if (!p) continue;
    if (p.state === 'blocked') {
      if (p.kind === 'question') hasQuestion = true;
      else return 'alert';
    } else if (p.state === 'error' && !p.read) {
      return 'alert';
    }
  }
  return hasQuestion ? 'question' : null;
}

/** Combine workspace-level agent state (Claude/Codex/Gemini) with OSC 7501 working/done/idle states. */
export function combineWorkspaceWorkState(
  claude: WorkspaceAgentState | null,
  programs: readonly (ProgramTabStatus | undefined)[],
): WorkspaceAgentState | null {
  let hasPermission = claude === 'permission';
  let hasActive = claude === 'active';
  let hasIdleUnread = claude === 'idle-unread';
  let hasIdleRead = claude === 'idle-read';

  for (const p of programs) {
    if (!p) continue;
    if (p.state === 'blocked' || (p.state === 'error' && !p.read)) hasPermission = true;
    else if (p.state === 'working') hasActive = true;
    else if (p.state === 'done' || p.state === 'idle') {
      if (p.read) hasIdleRead = true;
      else hasIdleUnread = true;
    } else if (p.state === 'error' && p.read) {
      hasIdleRead = true;
    }
  }

  if (hasPermission) return 'permission';
  if (hasActive) return 'active';
  if (hasIdleUnread) return 'idle-unread';
  if (hasIdleRead) return 'idle-read';
  return null;
}

export interface FooterBreakdown {
  permission: string[];
  active: string[];
  idleUnread: string[];
  idleRead: string[];
  programWorkingCount: number;
  programWaitingCount: number;
  programFinishedCount: number;
  programIdleReadCount: number;
}

/** Merge agent footer buckets with non-agent OSC 7501 tab statuses (disjoint by tabId). */
export function mergeFooterBreakdown(
  agents: { permission: string[]; active: string[]; idleUnread: string[]; idleRead: string[] },
  programs: ReadonlyArray<{ tabId: string; status: ProgramTabStatus }>,
): FooterBreakdown {
  const seen = new Set<string>([
    ...agents.permission,
    ...agents.active,
    ...agents.idleUnread,
    ...agents.idleRead,
  ]);
  const permission = [...agents.permission];
  const active = [...agents.active];
  const idleUnread = [...agents.idleUnread];
  const idleRead = [...agents.idleRead];
  let programWorkingCount = 0;
  let programWaitingCount = 0;
  let programFinishedCount = 0;
  let programIdleReadCount = 0;

  for (const { tabId, status } of programs) {
    if (seen.has(tabId)) continue;
    seen.add(tabId);
    if (status.state === 'blocked' || (status.state === 'error' && !status.read)) {
      permission.push(tabId);
      programWaitingCount++;
    } else if (status.state === 'working') {
      active.push(tabId);
      programWorkingCount++;
    } else if (status.state === 'done' || status.state === 'idle') {
      if (status.read) {
        idleRead.push(tabId);
        programIdleReadCount++;
      } else {
        idleUnread.push(tabId);
        programFinishedCount++;
      }
    } else if (status.state === 'error' && status.read) {
      idleRead.push(tabId);
      programIdleReadCount++;
    }
  }

  return {
    permission,
    active,
    idleUnread,
    idleRead,
    programWorkingCount,
    programWaitingCount,
    programFinishedCount,
    programIdleReadCount,
  };
}
