import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { CATALOG, reachable, ruleSettingId, type PrefsView } from './catalog';
import { DESHITTIFY_GROUPS } from './deshittify';
import { PAGES, PAGE_GROUPS, resolvePage, type PageId } from './pages';
import { parseRich, plainText } from './rich';

const lib = (path: string) => fileURLToPath(new URL(`../${path}`, import.meta.url));
const source = (path: string) => readFileSync(lib(path), 'utf8');

/** Which file draws each page. Read from the host, so a page it doesn't draw is caught too. */
const host = readFileSync(fileURLToPath(new URL('../../routes/preferences/+page.svelte', import.meta.url)), 'utf8');
const imports = new Map(
  [...host.matchAll(/import (\w+) from '\$lib\/(components\/[^']+\.svelte)'/g)].map((m) => [m[1], m[2]]),
);
const drawn = new Map(
  [...host.matchAll(/^\s+(\w+): (\w+(?:Page|Pane|Section)),$/gm)].map((m) => [m[1] as PageId, imports.get(m[2])!]),
);

/** The settings a page's file draws: a literal id on a row, or a `data-setting` mark. */
function settingsIn(path: string): string[] {
  const text = source(path);
  return [
    ...text.matchAll(/<Pref(?:Row|Toggle|Select|Number)\b[^>]*?\sid="([^"]+)"/gs),
    ...text.matchAll(/data-setting="([^"]+)"/g),
  ].map((m) => m[1]);
}

describe('the settings catalogue', () => {
  it('has a file for every page', () => {
    expect([...drawn.keys()].sort()).toEqual(PAGES.map((p) => p.id).sort());
    for (const path of drawn.values()) expect(path).toBeTruthy();
  });

  it('lists exactly the settings each page draws', () => {
    for (const [page, path] of drawn) {
      const listed = [...CATALOG].filter(([id, e]) => e.page === page && !id.startsWith('ds-')).map(([id]) => id);
      expect([...new Set(settingsIn(path))].sort(), `${page} (${path})`).toEqual(listed.sort());
    }
  });

  it('draws each setting once', () => {
    for (const path of drawn.values()) {
      const found = settingsIn(path);
      expect(found.length, path).toBe(new Set(found).size);
    }
  });

  it('puts every section heading it names on that page', () => {
    for (const [page, path] of drawn) {
      if (page === 'deshittify') continue;
      const text = source(path);
      for (const e of CATALOG.values()) {
        if (e.page === page) expect(text, `${page}: ${e.heading}`).toContain(`heading="${e.heading}"`);
      }
    }
  });

  it('has every Deshittification rule', () => {
    const rules = DESHITTIFY_GROUPS.flatMap((g) => g.rules.map((r) => r.id));
    for (const id of rules) expect(CATALOG.has(ruleSettingId(id))).toBe(true);
    expect(new Set(rules).size).toBe(rules.length);
  });

  it('points a hidden setting at a switch on the same page, without loops', () => {
    const none = new Proxy({}, { get: () => false }) as PrefsView;
    for (const [id, e] of CATALOG) {
      if (!e.behind) continue;
      expect(CATALOG.get(e.behind.id)?.page, id).toBe(e.page);
      expect(CATALOG.get(reachable(id, none).id)?.behind?.shown(none) ?? true, id).toBe(true);
    }
  });

  it('goes to the outermost switch that is off', () => {
    const prefs = (p: Partial<PrefsView>) => p as PrefsView;
    expect(reachable('claude-code-auto-resume', prefs({ claudeCodeIde: false, claudeCodeHooks: true })))
      .toEqual({ id: 'claude-code-ide', hidden: true });
    expect(reachable('claude-code-auto-resume', prefs({ claudeCodeIde: true, claudeCodeHooks: false })))
      .toEqual({ id: 'claude-code-hooks', hidden: true });
    expect(reachable('claude-code-auto-resume', prefs({ claudeCodeIde: true, claudeCodeHooks: true })))
      .toEqual({ id: 'claude-code-auto-resume', hidden: false });
  });
});

describe('pages', () => {
  it('resolves the merged pages, and nothing it does not know', () => {
    expect(resolvePage('ui', 'mac')).toBe('terminal');
    expect(resolvePage('permissions', null)).toBe('general');
    expect(resolvePage('updates', 'mac')).toBe('general');
    expect(resolvePage('workspace', 'mac')).toBe('tabs');
    expect(resolvePage('files', 'mac')).toBe('files');
    expect(resolvePage('mail', 'mac')).toBe('mail');
    expect(resolvePage('mail', 'windows')).toBeNull();
    for (const id of ['nope', '', null, 'constructor']) expect(resolvePage(id, 'mac')).toBeNull();
  });

  it('lists each page once', () => {
    const all = PAGE_GROUPS.flatMap((g) => g.pages.map((p) => p.id));
    expect(new Set(all).size).toBe(all.length);
  });
});

describe('hint markup', () => {
  it('splits code and strong text out', () => {
    expect(parseRich('Run `git status` or **stop**.')).toEqual([
      { kind: 'text', text: 'Run ' },
      { kind: 'code', text: 'git status' },
      { kind: 'text', text: ' or ' },
      { kind: 'strong', text: 'stop' },
      { kind: 'text', text: '.' },
    ]);
  });

  it('leaves no marks behind in any hint', () => {
    for (const [id, e] of CATALOG) {
      expect(plainText(e.hint ?? ''), id).not.toMatch(/\*\*|`|\{(mod|alt)\}/);
    }
  });
});
