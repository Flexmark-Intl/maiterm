import { describe, expect, it } from 'vitest';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdtempSync, mkdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { buildInstallSnippet, buildShellIntegrationSnippet } from './shellIntegration';

const hasZsh = existsSync('/bin/zsh');
const hasBash = existsSync('/bin/bash');
const hasPython3 = existsSync('/usr/bin/python3');
const pinnedPath = '/usr/bin:/bin:/usr/sbin:/sbin';
const hasGnuHyperlinkLs = (() => {
  try {
    execFileSync('ls', ['--hyperlink=auto', '/'], { stdio: 'ignore', env: { PATH: pinnedPath } });
    return true;
  } catch {
    return false;
  }
})();

/** Run a shell script attached to a real PTY (`[ -t 1 ]` is true) via Python's stdlib `pty`. */
function runInPty(shell: string, args: string[], env: Record<string, string>): string {
  const py = [
    'import os, pty, select, subprocess, sys',
    'master, slave = pty.openpty()',
    'p = subprocess.Popen(sys.argv[1:], stdin=slave, stdout=slave, stderr=slave)',
    'os.close(slave)',
    'out = bytearray()',
    'while True:',
    '    r, _, _ = select.select([master], [], [], 0.05)',
    '    if r:',
    '        try:',
    '            chunk = os.read(master, 4096)',
    '            if not chunk:',
    '                break',
    '            out.extend(chunk)',
    '        except OSError:',
    '            break',
    '    elif p.poll() is not None:',
    '        while select.select([master], [], [], 0)[0]:',
    '            try:',
    '                chunk = os.read(master, 4096)',
    '                if not chunk:',
    '                    break',
    '                out.extend(chunk)',
    '            except OSError:',
    '                break',
    '        break',
    'os.close(master)',
    'rc = p.wait()',
    'sys.stdout.buffer.write(out)',
    'sys.exit(rc)',
  ].join('\n');
  return execFileSync('/usr/bin/python3', ['-c', py, shell, ...args], { env, encoding: 'utf8' });
}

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

  it.skipIf((!hasZsh && !hasBash) || hasGnuHyperlinkLs)('session and installed l() preserve BSD colors on tty, stay clean in pipes, and strip SGR from OSC 8 URIs', () => {
    const base = mkdtempSync(join(tmpdir(), 'maiterm-shell-l-color-'));
    const work = join(base, 'work');
    mkdirSync(join(work, 'sub dir'), { recursive: true });
    writeFileSync(join(work, 'plain.txt'), 'hi');
    const exe = join(work, 'run (me).sh');
    writeFileSync(exe, '#!/bin/sh\n');
    chmodSync(exe, 0o755);
    symlinkSync('plain.txt', join(work, 'sym (1)'));
    const realWork = realpathSync(work);

    const assertCleanOsc8 = (out: string, suffix: string) => {
      const marker = `\x1b]8;;file://${realWork}/${suffix}\x1b\\`;
      expect(out).toContain(marker);
      for (const part of out.split('\x1b]8;;file://').slice(1)) {
        const uri = part.split('\x1b\\')[0] ?? '';
        expect(uri).not.toContain('\x1b');
      }
    };

    try {
      const sessionSetup = stripStty(buildShellIntegrationSnippet({ shellTitle: false, shellIntegration: true })!);
      const installCmd = stripStty(buildInstallSnippet());
      const shells = [hasZsh ? '/bin/zsh' : null, hasBash ? '/bin/bash' : null].filter(Boolean) as string[];

      for (const shell of shells) {
        const home = join(base, shell.endsWith('zsh') ? 'home-zsh' : 'home-bash');
        mkdirSync(home, { recursive: true });
        const shellArgs = (script: string) => (shell.endsWith('zsh') ? ['-f', '-c', script] : ['-c', script]);
        const baseEnv = {
          HOME: home,
          PATH: pinnedPath,
          TERM: 'xterm-256color',
          CLICOLOR: '1',
        };

        // Install permanent rc snippet so we test L_FUNCTION_RC_LINES too.
        execFileSync(shell, shellArgs(installCmd), { env: baseEnv, encoding: 'utf8' });
        const rcFile = join(home, shell.endsWith('zsh') ? '.zshrc' : '.bashrc');

        for (const [mode, load] of [
          ['session', sessionSetup],
          ['installed', `. "${rcFile}"`],
        ] as const) {
          // 1. Piped with CLICOLOR=1 (non-tty): zero SGR codes, clean OSC 8 links.
          const pipeOut = execFileSync(shell, shellArgs(`${load}\ncd "${realWork}"\nl`), {
            env: baseEnv,
            encoding: 'utf8',
          });
          expect(pipeOut, `${shell} ${mode} piped`).not.toContain('\x1b[');
          assertCleanOsc8(pipeOut, 'run%20%28me%29.sh');

          // 2. Forced color (simulating colored BSD ls output into awk): colors kept in display text,
          //    stripped from OSC 8 URIs in both single-dir and multi-arg (abs + rel) modes.
          const colorScript = `${load}\ncd "${realWork}"\nl\nprintf '\\n---MULTI---\\n'\nl "${realWork}/run (me).sh" "sym (1)" plain.txt`;
          const colorOut = execFileSync(shell, shellArgs(colorScript), {
            env: { ...baseEnv, CLICOLOR_FORCE: '1' },
            encoding: 'utf8',
          });
          const [singleOut, multiOut] = colorOut.split('---MULTI---');
          expect(singleOut, `${shell} ${mode} single colored`).toContain('\x1b[');
          expect(multiOut, `${shell} ${mode} multi colored`).toContain('\x1b[');
          assertCleanOsc8(singleOut, 'run%20%28me%29.sh');
          assertCleanOsc8(singleOut, 'sym%20%281%29');
          expect(singleOut).toContain('\x1b]8;;\x1b\\ -> plain.txt');
          assertCleanOsc8(multiOut, 'run%20%28me%29.sh');
          assertCleanOsc8(multiOut, 'sym%20%281%29');
          assertCleanOsc8(multiOut, 'plain.txt');

          const exePrefix = `\x1b]8;;file://${realWork}/run%20%28me%29.sh\x1b\\`;
          const exeDisplay = (singleOut.split(exePrefix)[1] ?? '').split('\x1b]8;;\x1b\\')[0] ?? '';
          expect(exeDisplay).toContain('\x1b[');
          expect(exeDisplay).toContain('run (me).sh');

          // 3. Real PTY (`[ -t 1 ]` is true): verify CLICOLOR=1, alias ls='ls -G' (Oh My Zsh default),
          //    explicit `l -G`, and `--color=never` exercise the real TTY detection and alias paths.
          if (hasPython3) {
            const ptyColorOut = runInPty(shell, shellArgs(`${load}\ncd "${realWork}"\nl`), baseEnv);
            expect(ptyColorOut, `${shell} ${mode} PTY CLICOLOR=1`).toContain('\x1b[');
            assertCleanOsc8(ptyColorOut, 'run%20%28me%29.sh');

            const ptyNeverOut = runInPty(shell, shellArgs(`${load}\ncd "${realWork}"\nl --color=never`), baseEnv);
            expect(ptyNeverOut, `${shell} ${mode} PTY --color=never`).not.toContain('\x1b[');
            assertCleanOsc8(ptyNeverOut, 'run%20%28me%29.sh');

            const noClicolorEnv = { HOME: home, PATH: pinnedPath, TERM: 'xterm-256color' };
            const ptyFlagOut = runInPty(shell, shellArgs(`${load}\ncd "${realWork}"\nl -G`), noClicolorEnv);
            expect(ptyFlagOut, `${shell} ${mode} PTY l -G`).toContain('\x1b[');
            assertCleanOsc8(ptyFlagOut, 'run%20%28me%29.sh');

            const ptyAutoOut = runInPty(
              shell,
              shellArgs(`${load}\ncd "${realWork}"\nl --color=auto\nprintf '\\nLEAK=%s:%s\\n' "\${CLICOLOR:-}" "\${CLICOLOR_FORCE:-}"`),
              noClicolorEnv,
            );
            expect(ptyAutoOut, `${shell} ${mode} PTY l --color=auto`).toContain('\x1b[');
            expect(ptyAutoOut).toMatch(/LEAK=:\r?\n/);
            assertCleanOsc8(ptyAutoOut, 'run%20%28me%29.sh');

            // Define `alias ls='ls -G'` both before and after loading `l()`.
            const loadFile = join(base, `${mode}-${shell.endsWith('zsh') ? 'zsh' : 'bash'}.sh`);
            writeFileSync(loadFile, mode === 'session' ? sessionSetup : readFileSync(rcFile, 'utf8'));
            const aliasPre = shell.endsWith('bash') ? 'shopt -s expand_aliases\n' : '';
            const ptyAliasOut = runInPty(
              shell,
              shellArgs(`${aliasPre}alias ls='ls -G'\n. "${loadFile}"\ncd "${realWork}"\nl`),
              noClicolorEnv,
            );
            expect(ptyAliasOut, `${shell} ${mode} PTY alias ls='ls -G'`).toContain('\x1b[');
            assertCleanOsc8(ptyAliasOut, 'run%20%28me%29.sh');

            const ptyPostAliasOut = runInPty(
              shell,
              shellArgs(`${aliasPre}. "${loadFile}"\nalias ls='ls -G'\ncd "${realWork}"\nl`),
              noClicolorEnv,
            );
            expect(ptyPostAliasOut, `${shell} ${mode} PTY post-def alias ls='ls -G'`).toContain('\x1b[');
            assertCleanOsc8(ptyPostAliasOut, 'run%20%28me%29.sh');
          }
        }
      }
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });
});
