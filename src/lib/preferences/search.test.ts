import { describe, expect, it } from 'vitest';
import { fold, searchSettings } from './search';

const ids = (q: string, platform: 'mac' | 'windows' | null = 'mac') =>
  searchSettings(q, platform).map((h) => (h.kind === 'page' ? `page:${h.page}` : h.id));

describe('searchSettings', () => {
  it('finds nothing for an empty query', () => {
    expect(ids('')).toEqual([]);
    expect(ids('  ,. ')).toEqual([]);
  });

  it('puts a setting named exactly that first', () => {
    expect(ids('scrollback limit')[0]).toBe('scrollback');
    expect(ids('theme')[0]).toBe('theme');
    expect(ids('Enable follow-ups')[0]).toBe('overlord-follow-ups');
  });

  it('finds settings by everyday words', () => {
    expect(ids('dark mode')).toContain('theme');
    expect(ids('todo')).toContain('tasks-enabled');
    expect(ids('pair phone')).toContain('mailink-devices');
    expect(ids('telemetry')).toContain('ds-cc_disable_telemetry');
    expect(ids('co-authored')).toContain('ds-cc_include_co_authored_by');
  });

  it('finds the pages that were merged, by their old names', () => {
    expect(ids('scrollback')).toContain('page:terminal');
    expect(ids('updates')).toContain('page:general');
    expect(ids('permissions')).toContain('page:general');
    expect(ids('workspace')).toContain('page:tabs');
  });

  it('needs every word to match', () => {
    expect(ids('codex hooks')).toContain('codex-hooks');
    expect(ids('codex hooks')).not.toContain('claude-code-hooks');
    expect(ids('theme zzzz')).toEqual([]);
  });

  it('matches word starts, and the inside of a word only from four letters', () => {
    expect(ids('scrollb')).toContain('scrollback');
    expect(ids('back')).toContain('scrollback');
    expect(ids('ack')).not.toContain('scrollback');
  });

  it('leaves out what this platform does not have', () => {
    expect(ids('full disk access', 'mac')).toContain('full-disk-access');
    expect(ids('full disk access', null)).not.toContain('full-disk-access');
    expect(ids('mail', null)).not.toContain('page:mail');
    expect(ids('default shell', 'mac')).not.toContain('windows-shell');
    expect(ids('default shell', 'windows')[0]).toBe('windows-shell');
  });

  it('reads past quotes, accents and case', () => {
    expect(fold('Don’t DÉJÀ')).toBe('dont deja');
    expect(ids("agent's")).toEqual(ids('agents'));
  });
});
