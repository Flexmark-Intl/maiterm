export type MeshReadinessIssue = 'unregistered' | 'unnamed' | 'unregistered-unnamed';

/** Grace window after a PTY spawns before flagging an unregistered agent tab (ms).
 *  Gives local and SSH auto-resume sessions time to start and fire SessionStart. */
export const MESH_UNREADY_GRACE_MS = 25_000;

export interface MeshReadinessInput {
  isMeshWorkspace: boolean;
  isTerminal: boolean;
  isService: boolean;
  isHive: boolean;
  isSuspended: boolean;
  hasLivePty: boolean;
  hasRuntime: boolean;
  hasLiveAgent: boolean;
  hasCustomName: boolean;
  /** ms epoch when the PTY registered (0 for reattached/pre-existing PTYs, null if unknown). */
  ptyRegisteredAt?: number | null;
  now?: number;
  graceMs?: number;
}

export interface MeshReadinessResult {
  issue: MeshReadinessIssue | null;
  /** If an unregistered agent tab is still inside its startup grace window, ms until expiry. */
  retryInMs: number | null;
}

/**
 * Determine whether a tab in a mesh workspace has an abnormal mesh readiness failure that
 * needs the human to visit, fix, close, or ignore the tab.
 *
 * Plain shells (no live agent and no persisted agent runtime), suspended tabs, service tabs,
 * and Hive tabs are intentionally outside the mesh and never flagged.
 */
export function getMeshReadiness(input: MeshReadinessInput): MeshReadinessResult {
  if (
    !input.isMeshWorkspace ||
    !input.isTerminal ||
    input.isService ||
    input.isHive ||
    input.isSuspended ||
    !input.hasLivePty
  ) {
    return { issue: null, retryInMs: null };
  }

  // Plain non-agent shell tab — not expected to participate in the mesh.
  if (!input.hasLiveAgent && !input.hasRuntime) {
    return { issue: null, retryInMs: null };
  }

  // Live agent: joins as soon as the tab has a custom name.
  if (input.hasLiveAgent) {
    return {
      issue: input.hasCustomName ? null : 'unnamed',
      retryInMs: null,
    };
  }

  // Previously an agent (`hasRuntime`), PTY is live, but no agent session is registered.
  // Allow a brief grace window for fresh spawns / SSH auto-resume before warning.
  const now = input.now ?? Date.now();
  const graceMs = input.graceMs ?? MESH_UNREADY_GRACE_MS;
  if (input.ptyRegisteredAt != null && input.ptyRegisteredAt > 0) {
    const elapsed = now - input.ptyRegisteredAt;
    if (elapsed < graceMs) {
      return { issue: null, retryInMs: Math.max(0, graceMs - elapsed) };
    }
  }

  return {
    issue: input.hasCustomName ? 'unregistered' : 'unregistered-unnamed',
    retryInMs: null,
  };
}

export function meshReadinessTooltip(issue: MeshReadinessIssue): string {
  switch (issue) {
    case 'unnamed':
      return 'Not in mesh — double-click to name this tab so peers can reach it.';
    case 'unregistered':
      return "Not in mesh — agent isn't registered. Open this tab to check what's blocking it, or close it.";
    case 'unregistered-unnamed':
      return "Not in mesh — agent isn't registered and tab needs a name. Open this tab to check or close it.";
  }
}
