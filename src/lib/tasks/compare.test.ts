import { describe, expect, it } from 'vitest';
import { compareKindOf, decisionUrl, formatDuration, kindOfMime, optionAssetIds } from './compare';

const info = (asset_id: string, mime: string, available = true) => ({ asset_id, mime, bytes: 1, available });

describe('decision compare helpers', () => {
  it('serves by asset id on each platform', () => {
    expect(decisionUrl('a1', false)).toBe('decision://localhost/a1');
    expect(decisionUrl('a1', true)).toBe('http://decision.localhost/a1');
    expect(decisionUrl('a/b', false)).toBe('decision://localhost/a%2Fb');
  });

  it('reads the kind from the stored type', () => {
    expect(kindOfMime('image/png')).toBe('image');
    expect(kindOfMime('Audio/WAV')).toBe('audio');
    expect(kindOfMime('video/mp4')).toBe('video');
    expect(kindOfMime('application/pdf')).toBeNull();
  });

  it('compares only when every option has a staged file', () => {
    const f = (asset_id?: string) => ({ label: 'x', file: { path: '/p', asset_id } });
    expect(optionAssetIds({ options: [f('a'), f('b')] })).toEqual(['a', 'b']);
    expect(optionAssetIds({ options: [f('a'), f()] })).toBeNull();
    expect(optionAssetIds({ options: [f('a')] })).toBeNull();
    expect(optionAssetIds({ options: [f('a'), { label: 'no file' }] })).toBeNull();
    expect(optionAssetIds(null)).toBeNull();
  });

  it('compares one kind only, and only files Rust knows', () => {
    expect(compareKindOf(['a', 'b'], [info('a', 'image/png'), info('b', 'image/jpeg')])).toBe('image');
    expect(compareKindOf(['a', 'b'], [info('a', 'audio/wav'), info('b', 'video/mp4')])).toBeNull();
    expect(compareKindOf(['a', 'b'], [info('a', 'audio/wav')])).toBeNull();
    expect(compareKindOf(['a', 'b'], [info('a', 'text/plain'), info('b', 'text/plain')])).toBeNull();
    expect(compareKindOf(['a', 'b'], [info('a', 'audio/wav'), info('b', 'audio/mpeg', false)])).toBe('audio');
  });

  it('formats a take length', () => {
    expect(formatDuration(65)).toBe('1:05');
    expect(formatDuration(3723)).toBe('1:02:03');
    expect(formatDuration(NaN)).toBe('0:00');
  });
});
