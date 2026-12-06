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

  it('diffs mesh link selections accurately', () => {
    expect(diffMeshLinks(['a', 'b'], ['b', 'a'])).toEqual({ added: [], removed: [], unchanged: true });
    expect(diffMeshLinks(['a', 'b'], ['b', 'c', 'd'])).toEqual({
      added: ['c', 'd'],
      removed: ['a'],
      unchanged: false,
    });
  });
});
