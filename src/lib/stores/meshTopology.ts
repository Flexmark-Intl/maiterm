/**
 * Pure pairwise mesh topology helpers (docs/mesh-workspace.md §17).
 *
 * Linked meshes are explicit, symmetric, and NON-TRANSITIVE: linking A with B and B with C
 * lets B talk to both A and C, while A and C remain isolated unless explicitly linked.
 * A link is active only when both workspaces are meshes (`bridge_all`) in the same window
 * and mutually list each other in `mesh_links`.
 */

export interface MeshWorkspaceNode {
  id: string;
  bridge_all?: boolean;
  mesh_links?: string[];
  overlord?: boolean;
  hive?: unknown;
}

/** Whether two workspaces in the same window are directly linked as mesh peers. */
export function areWorkspacesMeshLinked(a: MeshWorkspaceNode, b: MeshWorkspaceNode): boolean {
  if (a.id === b.id || !a.bridge_all || !b.bridge_all) return false;
  return (a.mesh_links ?? []).includes(b.id) && (b.mesh_links ?? []).includes(a.id);
}

/** Workspaces whose agents are directly reachable from `ws` in this window (sidebar order):
 *  `ws` itself plus every `bridge_all` workspace in `all` directly linked with `ws`. */
export function meshNeighborhood<W extends MeshWorkspaceNode>(ws: W, all: readonly W[]): W[] {
  if (!ws.bridge_all) return [ws];
  return all.filter((w) => w.id === ws.id || areWorkspacesMeshLinked(ws, w));
}

/** Direct linked peers of `ws` in this window (excluding `ws` itself), in sidebar order. */
export function directLinkedWorkspaces<W extends MeshWorkspaceNode>(ws: W, all: readonly W[]): W[] {
  if (!ws.bridge_all) return [];
  return all.filter((w) => areWorkspacesMeshLinked(ws, w));
}

/** Whether a topic persisted on `homeWsId` is visible to workspace `ws` in this window.
 *  - Own workspace's topics are always visible.
 *  - A directly linked neighbor's topic is visible if it includes a participant in `ws` OR
 *    every participant lives inside `ws`'s direct neighborhood (e.g. a freshly started topic
 *    on the hub before narrowing to a third workspace). Private threads between the neighbor
 *    and a third workspace not linked to `ws` stay hidden from `ws`.
 *  - A 2-hop bridged topic (owned by `H`, bridged through a shared linked hub `B` that added
 *    a tab of `ws` as a participant) stays visible while `ws` has a participant AND some
 *    workspace directly linked to `ws` is still directly linked to `H`. */
export function isTopicVisibleToWorkspace<W extends MeshWorkspaceNode>(
  ws: W,
  all: readonly W[],
  homeWsId: string,
  participants: readonly string[],
  workspaceIdOfTab: (tabId: string) => string | null,
): boolean {
  if (!ws.bridge_all) return false;
  if (homeWsId === ws.id) return true;
  const home = all.find((w) => w.id === homeWsId);
  if (!home || !home.bridge_all) return false;

  const neighborhood = meshNeighborhood(ws, all);
  const neighborhoodIds = new Set(neighborhood.map((w) => w.id));
  const hasLocalParticipant = participants.some((tid) => workspaceIdOfTab(tid) === ws.id);

  if (areWorkspacesMeshLinked(ws, home)) {
    if (hasLocalParticipant) return true;
    return participants.every((tid) => {
      const pWs = workspaceIdOfTab(tid);
      return pWs === null || neighborhoodIds.has(pWs);
    });
  }

  if (!hasLocalParticipant) return false;
  return neighborhood.some((bridge) => bridge.id !== ws.id && areWorkspacesMeshLinked(bridge, home));
}

/** Compute the added/removed workspace IDs when replacing `currentLinkedIds` with `nextIds`. */
export function diffMeshLinks(currentLinkedIds: readonly string[], nextIds: readonly string[]): {
  added: string[];
  removed: string[];
  unchanged: boolean;
} {
  const cur = new Set(currentLinkedIds);
  const next = new Set(nextIds);
  const added = [...next].filter((id) => !cur.has(id));
  const removed = [...cur].filter((id) => !next.has(id));
  return { added, removed, unchanged: added.length === 0 && removed.length === 0 };
}
