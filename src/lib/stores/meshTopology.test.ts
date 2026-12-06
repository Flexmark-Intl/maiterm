import { describe, it, expect } from 'vitest';
import {
  areWorkspacesMeshLinked,
  meshNeighborhood,
  directLinkedWorkspaces,
  isTopicVisibleToWorkspace,
  diffMeshLinks,
  type MeshWorkspaceNode,
} from './meshTopology';

const ws = (id: string, bridge_all = true, mesh_links: string[] = []): MeshWorkspaceNode => ({
  id,
  bridge_all,
  mesh_links,
});

describe('meshTopology (explicit pairwise non-transitive links)', () => {
  it('requires both workspaces to be meshes and mutually list each other', () => {
    const a = ws('a', true, ['b']);
    const b = ws('b', true, ['a']);
    const oneWay = ws('c', true, ['a']);
    const plain = ws('d', false, ['a']);

    expect(areWorkspacesMeshLinked(a, b)).toBe(true);
    expect(areWorkspacesMeshLinked(b, a)).toBe(true);
    expect(areWorkspacesMeshLinked(a, a)).toBe(false);
    expect(areWorkspacesMeshLinked(a, oneWay)).toBe(false);
    expect(areWorkspacesMeshLinked(a, plain)).toBe(false);
  });

  it('is non-transitive in a hub topology (maiTerm — maiSoft — maiLink)', () => {
    const maiSoft = ws('soft', true, ['term', 'link']);
    const maiTerm = ws('term', true, ['soft']);
    const maiLink = ws('link', true, ['soft']);
    const all = [maiSoft, maiTerm, maiLink];

    expect(meshNeighborhood(maiSoft, all).map((w) => w.id)).toEqual(['soft', 'term', 'link']);
    expect(meshNeighborhood(maiTerm, all).map((w) => w.id)).toEqual(['soft', 'term']);
    expect(meshNeighborhood(maiLink, all).map((w) => w.id)).toEqual(['soft', 'link']);
    expect(directLinkedWorkspaces(maiTerm, all).map((w) => w.id)).toEqual(['soft']);
    expect(areWorkspacesMeshLinked(maiTerm, maiLink)).toBe(false);
  });

  it('hides private hub-to-other topics from unlinked spokes while allowing shared and 2-hop bridged topics', () => {
    const maiSoft = ws('soft', true, ['term', 'link']);
    const maiTerm = ws('term', true, ['soft']);
    const maiLink = ws('link', true, ['soft']);
    const all = [maiSoft, maiTerm, maiLink];
    const ownerWs: Record<string, string> = {
      't-soft': 'soft',
      't-term': 'term',
      't-link': 'link',
    };
    const wsOf = (tid: string) => ownerWs[tid] ?? null;

    // Fresh topic started on maiSoft (no external participants yet): visible to both spokes.
    expect(isTopicVisibleToWorkspace(maiTerm, all, 'soft', ['t-soft'], wsOf)).toBe(true);
    expect(isTopicVisibleToWorkspace(maiLink, all, 'soft', ['t-soft'], wsOf)).toBe(true);

    // Private maiSoft <-> maiTerm topic: visible to maiSoft & maiTerm, hidden from maiLink.
    expect(isTopicVisibleToWorkspace(maiSoft, all, 'soft', ['t-soft', 't-term'], wsOf)).toBe(true);
    expect(isTopicVisibleToWorkspace(maiTerm, all, 'soft', ['t-soft', 't-term'], wsOf)).toBe(true);
    expect(isTopicVisibleToWorkspace(maiLink, all, 'soft', ['t-soft', 't-term'], wsOf)).toBe(false);

    // Topic owned by maiTerm, started with maiSoft: hidden from maiLink until maiLink joins.
    expect(isTopicVisibleToWorkspace(maiLink, all, 'term', ['t-term', 't-soft'], wsOf)).toBe(false);

    // Hub maiSoft loops maiLink into maiTerm's topic: maiLink can now reply to maiSoft on it.
    expect(isTopicVisibleToWorkspace(maiLink, all, 'term', ['t-term', 't-soft', 't-link'], wsOf)).toBe(true);

    // If maiSoft unlinks from maiTerm, the 2-hop bridge breaks and maiLink no longer sees it.
    const unlinkedAll = [
      ws('soft', true, ['link']),
      ws('term', true, []),
      ws('link', true, ['soft']),
    ];
    expect(isTopicVisibleToWorkspace(unlinkedAll[2], unlinkedAll, 'term', ['t-term', 't-soft', 't-link'], wsOf)).toBe(false);
  });

  it('supports multi-hop participant chains (A — B — C — D) and ignores uninvolved cycle bridges', () => {
    // 3-hop chain: A — B — C — D, with an uninvolved workspace E bridging A and D in a cycle.
    const a = ws('a', true, ['b', 'e']);
    const b = ws('b', true, ['a', 'c']);
    const c = ws('c', true, ['b', 'd']);
    const d = ws('d', true, ['c', 'e']);
    const e = ws('e', true, ['a', 'd']);
    const all = [a, b, c, d, e];
    const wsOf = (tid: string) => ({ ta: 'a', tb: 'b', tc: 'c', td: 'd', te: 'e' }[tid] ?? null);

    // A -> B -> C -> D: D can see and reply on A's topic while the participating chain is live.
    expect(isTopicVisibleToWorkspace(d, all, 'a', ['ta', 'tb', 'tc', 'td'], wsOf)).toBe(true);
    // Uninvolved workspace E does NOT see A's private topic with B/C/D.
    expect(isTopicVisibleToWorkspace(e, all, 'a', ['ta', 'tb', 'tc', 'td'], wsOf)).toBe(false);

    // If B unlinks from C, the participating chain A—B | C—D breaks: D must NOT remain visible
    // through uninvolved workspace E.
    const broken = [
      ws('a', true, ['b', 'e']),
      ws('b', true, ['a']),
      ws('c', true, ['d']),
      ws('d', true, ['c', 'e']),
      ws('e', true, ['a', 'd']),
    ];
    expect(isTopicVisibleToWorkspace(broken[3], broken, 'a', ['ta', 'tb', 'tc', 'td'], wsOf)).toBe(false);
    expect(isTopicVisibleToWorkspace(broken[2], broken, 'a', ['ta', 'tb', 'tc', 'td'], wsOf)).toBe(false);
  });

  it('diffs mesh link selections accurately', () => {
    expect(diffMeshLinks(['a', 'b'], ['b', 'a'])).toEqual({ added: [], removed: [], unchanged: true });
    expect(diffMeshLinks(['a', 'b'], ['b', 'c', 'd'])).toEqual({
      added: ['c', 'd'],
      removed: ['a'],
      unchanged: false,
    });
  });
});
