import { describe, expect, it } from 'vitest';
import { getMeshReadiness, meshReadinessTooltip, MESH_UNREADY_GRACE_MS, type MeshReadinessInput } from './meshReadiness';

function base(overrides: Partial<MeshReadinessInput> = {}): MeshReadinessInput {
  return {
    isMeshWorkspace: true,
    isTerminal: true,
    isService: false,
    isHive: false,
    isSuspended: false,
    hasLivePty: true,
    hasRuntime: true,
    hasLiveAgent: false,
    hasCustomName: true,
    ptyRegisteredAt: 1_000,
    now: 1_000 + MESH_UNREADY_GRACE_MS,
    ...overrides,
  };
}

describe('getMeshReadiness', () => {
  it('returns null outside mesh workspaces and for non-eligible tabs', () => {
    expect(getMeshReadiness(base({ isMeshWorkspace: false }))).toEqual({ issue: null, retryInMs: null });
    expect(getMeshReadiness(base({ isTerminal: false }))).toEqual({ issue: null, retryInMs: null });
    expect(getMeshReadiness(base({ isService: true }))).toEqual({ issue: null, retryInMs: null });
    expect(getMeshReadiness(base({ isHive: true }))).toEqual({ issue: null, retryInMs: null });
    expect(getMeshReadiness(base({ isSuspended: true }))).toEqual({ issue: null, retryInMs: null });
    expect(getMeshReadiness(base({ hasLivePty: false }))).toEqual({ issue: null, retryInMs: null });
  });

  it('ignores plain shell tabs that were never agents', () => {
    expect(getMeshReadiness(base({ hasRuntime: false, hasLiveAgent: false, hasCustomName: false }))).toEqual({
      issue: null,
      retryInMs: null,
    });
    expect(getMeshReadiness(base({ hasRuntime: false, hasLiveAgent: false, hasCustomName: true }))).toEqual({
      issue: null,
      retryInMs: null,
    });
  });

  it('marks ready live named agents as clean and unnamed live agents immediately as unnamed', () => {
    expect(getMeshReadiness(base({ hasLiveAgent: true, hasCustomName: true, now: 1_000 }))).toEqual({
      issue: null,
      retryInMs: null,
    });
    expect(getMeshReadiness(base({ hasLiveAgent: true, hasCustomName: false, now: 1_000 }))).toEqual({
      issue: 'unnamed',
      retryInMs: null,
    });
  });

  it('waits out the startup grace window for freshly spawned unregistered agent tabs', () => {
    expect(getMeshReadiness(base({ now: 1_000 + 5_000 }))).toEqual({
      issue: null,
      retryInMs: MESH_UNREADY_GRACE_MS - 5_000,
    });
    expect(getMeshReadiness(base({ now: 1_000 + MESH_UNREADY_GRACE_MS }))).toEqual({
      issue: 'unregistered',
      retryInMs: null,
    });
  });

  it('flags reattached pre-existing unregistered agent tabs (registeredAt = 0) immediately', () => {
    expect(getMeshReadiness(base({ ptyRegisteredAt: 0, now: 5_000 }))).toEqual({
      issue: 'unregistered',
      retryInMs: null,
    });
  });

  it('flags unregistered unnamed agent tabs with both reasons', () => {
    const res = getMeshReadiness(base({ hasCustomName: false }));
    expect(res).toEqual({ issue: 'unregistered-unnamed', retryInMs: null });
    expect(meshReadinessTooltip(res.issue!)).toContain('needs a name');
  });
});
