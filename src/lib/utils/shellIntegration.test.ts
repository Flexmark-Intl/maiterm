import { describe, expect, it } from 'vitest';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { buildInstallSnippet, buildShellIntegrationSnippet } from './shellIntegration';

const hasZsh = existsSync('/bin/zsh');
const hasBash = existsSync('/bin/bash');
const hasGnuHyperlinkLs = (() => {
  try {
    execFileSync('ls', ['--hyperlink=auto', '/'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
})();

/** Strip stty -echo/echo wrappers so snippets can execute non-interactively in tests. */
function stripStty(snippet: string): string {
  return snippet
    .split('\n')
    .filter((line) => line.trim() !== 'stty -echo' && line.trim() !== 'stty echo')
    .join('\n');
}

describe('shellIntegration', () => {
  it.skipIf(!hasZsh)('installs into $ZDOTDIR/.zshrc when ZDOTDIR is set in zsh', () => {
    const base = mkdtempSync(join(tmpdir(), 'maiterm-shell-int-'));
    const home = join(base, 'home');
    const zdotdir = join(base, 'xdg-zsh');
    mkdirSync(home, { recursive: true });
    mkdirSync(zdotdir, { recursive: true });
    try {
      const cmd = stripStty(buildInstallSnippet());
      execFileSync('/bin/zsh', ['-f', '-c', cmd], {
        env: { HOME: home, ZDOTDIR: zdotdir, PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
        encoding: 'utf8',
      });
      const rc = join(zdotdir, '.zshrc');
      expect(existsSync(rc)).toBe(true);
      expect(readFileSync(rc, 'utf8')).toContain('# aiterm-shell-integration');
      expect(existsSync(join(home, '.zshrc'))).toBe(false);
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });

  it.skipIf((!hasZsh && !hasBash) || hasGnuHyperlinkLs)('session l() BSD fallback handles flags and dash-prefixed dirs cleanly under both zsh and bash', () => {
    const base = mkdtempSync(join(tmpdir(), 'maiterm-shell-l-'));
    const work = join(base, 'work');
    mkdirSync(join(work, '-P'), { recursive: true });
    mkdirSync(join(work, '-'), { recursive: true });
    writeFileSync(join(work, 'alpha.txt'), 'a');
    writeFileSync(join(work, 'beta.txt'), 'b');
    writeFileSync(join(work, '-P', 'inside-p.txt'), 'p');
    writeFileSync(join(work, '-', 'inside-dash.txt'), 'd');
    try {
      const setup = stripStty(buildShellIntegrationSnippet({ shellTitle: true, shellIntegration: true })!);
      const script = `${setup}\ncd "${work}"\nl -t\nl -t "${work}"\nl -t alpha.txt beta.txt\nl -- -P\nl -- -\nl -\n`;
      for (const shell of [hasZsh ? '/bin/zsh' : null, hasBash ? '/bin/bash' : null].filter(Boolean) as string[]) {
        const args = shell === '/bin/zsh' ? ['-f', '-c', script] : ['-c', script];
        const out = execFileSync(shell, args, {
          env: { HOME: base, CDPATH: '/usr', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' },
          encoding: 'utf8',
        });
        expect(out).toContain('alpha.txt');
        expect(out).toContain('beta.txt');
        expect(out).toContain('/-P/inside-p.txt');
        expect(out).toContain('/-/inside-dash.txt');
      }
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });
});
