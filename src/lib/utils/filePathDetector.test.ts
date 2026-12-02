import { describe, it, expect } from 'vitest';
import type { IBuffer, IBufferCell, IBufferLine } from '@xterm/xterm';
import { detectFileLinks } from './filePathDetector';

interface StyledSpan {
  text: string;
  fg?: number; // 0 = default, non-zero = RGB color
  bg?: number; // 0 = default, non-zero = RGB color
}

interface MockLineSpec {
  spans: StyledSpan[];
  isWrapped?: boolean;
}

interface CellData {
  chars: string;
  width: number;
  fg: number;
  bg: number;
}

function charWidth(ch: string): number {
  const cp = ch.codePointAt(0) ?? 0;
  // Wide emoji / CJK ranges sufficient for unit tests
  if (
    cp >= 0x1f300 ||
    (cp >= 0x4e00 && cp <= 0x9fff) ||
    (cp >= 0x3000 && cp <= 0x30ff)
  ) {
    return 2;
  }
  return 1;
}

function makeBuffer(lines: Array<string | MockLineSpec>, cols: number): IBuffer {
  const builtLines: IBufferLine[] = lines.map((spec) => {
    const norm: MockLineSpec =
      typeof spec === 'string' ? { spans: [{ text: spec }], isWrapped: false } : spec;
    const cells: CellData[] = [];

    for (const span of norm.spans) {
      const fg = span.fg ?? 0;
      const bg = span.bg ?? 0;
      for (const ch of span.text) {
        const w = charWidth(ch);
        cells.push({ chars: ch, width: w, fg, bg });
        if (w === 2) {
          cells.push({ chars: '', width: 0, fg, bg });
        }
      }
    }
    while (cells.length < cols) {
      cells.push({ chars: '', width: 1, fg: 0, bg: 0 });
    }

    const line: IBufferLine = {
      isWrapped: norm.isWrapped ?? false,
      length: cells.length,
      getCell(col: number, reuse?: IBufferCell): IBufferCell | undefined {
        const data = cells[col];
        if (!data) return undefined;
        const target = (reuse ?? makeCell()) as MutableCell;
        target._data = data;
        return target;
      },
      translateToString(trimRight?: boolean): string {
        const s = cells.map((c) => (c.width === 0 ? '' : c.chars || ' ')).join('');
        return trimRight ? s.replace(/\s+$/, '') : s;
      },
    };
    return line;
  });

  return {
    type: 'normal',
    cursorY: 0,
    cursorX: 0,
    viewportY: 0,
    baseY: 0,
    length: builtLines.length,
    getLine(y: number): IBufferLine | undefined {
      return builtLines[y];
    },
    getNullCell(): IBufferCell {
      return makeCell();
    },
  };
}

interface MutableCell extends IBufferCell {
  _data: CellData;
}

function makeCell(): MutableCell {
  const cell: MutableCell = {
    _data: { chars: '', width: 1, fg: 0, bg: 0 },
    getWidth() { return this._data.width; },
    getChars() { return this._data.chars; },
    getCode() { return this._data.chars.codePointAt(0) ?? 0; },
    getFgColorMode() { return this._data.fg === 0 ? 0 : 0x03000000; },
    getBgColorMode() { return this._data.bg === 0 ? 0 : 0x03000000; },
    getFgColor() { return this._data.fg; },
    getBgColor() { return this._data.bg; },
    isBold() { return 0; },
    isItalic() { return 0; },
    isDim() { return 0; },
    isUnderline() { return 0; },
    isBlink() { return 0; },
    isInverse() { return 0; },
    isInvisible() { return 0; },
    isStrikethrough() { return 0; },
    isOverline() { return 0; },
    isFgRGB() { return this._data.fg !== 0; },
    isBgRGB() { return this._data.bg !== 0; },
    isFgPalette() { return false; },
    isBgPalette() { return false; },
    isFgDefault() { return this._data.fg === 0; },
    isBgDefault() { return this._data.bg === 0; },
    isAttributeDefault() { return this._data.fg === 0 && this._data.bg === 0; },
  };
  return cell;
}

const ACCENT = 0x89b4fa;
const GREEN = 0x9ece6a;
const RED = 0xf38ba8;

describe('detectFileLinks', () => {
  const FULL_SCREENSHOT_PATH =
    '/Users/dprusak/Library/Application Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88cd-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png';

  it('stitches the 3-line wrapped styled path from Claude Code (with space + mid-word wrap + 2-space indent)', () => {
    const line1Prefix = '  The screenshot of the cancel card is at ';
    const line1Path = '/Users/dprusak/Library/Application';
    const line2Path =
      'Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88c';
    const line3Path = 'd-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png';
    const cols = 2 + line2Path.length; // 141

    const buf = makeBuffer(
      [
        { spans: [{ text: line1Prefix }, { text: line1Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line2Path, fg: ACCENT }] },
        {
          spans: [
            { text: '  ' },
            { text: line3Path, fg: ACCENT },
            { text: ". I've added these results to the board task." },
          ],
        },
      ],
      cols,
    );

    const expectedRange = {
      start: { x: line1Prefix.length + 1, y: 1 },
      end: { x: 2 + line3Path.length, y: 3 },
    };

    // Hovering any of the 3 lines must produce the same single multi-line link
    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(FULL_SCREENSHOT_PATH);
      expect(links[0].range).toEqual(expectedRange);
    }
  });

  it('stitches the same 3-line path under a Claude bullet (● ) on line 1', () => {
    const line1Prefix = '● The screenshot of the cancel card is at ';
    const line1Path = '/Users/dprusak/Library/Application';
    const line2Path =
      'Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88c';
    const line3Path = 'd-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png';
    const cols = 2 + line2Path.length;

    const buf = makeBuffer(
      [
        { spans: [{ text: line1Prefix }, { text: line1Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line2Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line3Path, fg: ACCENT }, { text: '.' }] },
      ],
      cols,
    );

    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(FULL_SCREENSHOT_PATH);
      expect(links[0].range.start).toEqual({ x: line1Prefix.length + 1, y: 1 });
      expect(links[0].range.end).toEqual({ x: 2 + line3Path.length, y: 3 });
    }
  });

  it('stitches the same 3-line path in a narrower TUI column inside a wider terminal', () => {
    const line1Prefix = '  The screenshot of the cancel card is at ';
    const line1Path = '/Users/dprusak/Library/Application';
    const line2Path =
      'Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88c';
    const line3Path = 'd-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png';
    const cols = 200; // wider than the 141-col wrapped column

    const buf = makeBuffer(
      [
        { spans: [{ text: line1Prefix }, { text: line1Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line2Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line3Path, fg: ACCENT }, { text: '. Done.' }] },
      ],
      cols,
    );

    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(FULL_SCREENSHOT_PATH);
    }
  });

  it('stitches the same 3-line path even with no ANSI colors (plain default text)', () => {
    const line1 = 'The screenshot of the cancel card is at /Users/dprusak/Library/Application';
    const line2 =
      'Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88c';
    const line3 =
      "d-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png. I've added these results.";
    const cols = line2.length;

    const buf = makeBuffer([line1, line2, line3], cols);

    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(FULL_SCREENSHOT_PATH);
      expect(links[0].range).toEqual({
        start: { x: line1.indexOf('/Users') + 1, y: 1 },
        end: { x: line3.indexOf('.png') + 4, y: 3 },
      });
    }
  });

  it('stitches raw terminal soft-wrapped paths without spaces (even when isWrapped is false)', () => {
    const cols = 60;
    const full =
      '/Users/dprusak/DATA/IDE/maiSoft/maiTerm/src-tauri/src/claude_code/very_long_filename_here.rs';
    const row1 = full.slice(0, cols);
    const row2 = full.slice(cols);

    const buf = makeBuffer([row1, row2], cols);

    for (const lineNum of [1, 2]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(full);
      expect(links[0].range).toEqual({
        start: { x: 1, y: 1 },
        end: { x: row2.length, y: 2 },
      });
    }
  });

  it('stitches a 3-line unstyled path whose middle row has no slashes (long hash/UUID)', () => {
    const cols = 40;
    const full = `/tmp/blobs/${'a'.repeat(80)}.png`;
    const row1 = full.slice(0, cols);
    const row2 = full.slice(cols, cols * 2);
    const row3 = full.slice(cols * 2);

    const buf = makeBuffer([row1, row2, row3], cols);

    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(full);
    }
  });

  it('stitches native xterm isWrapped lines', () => {
    const cols = 50;
    const full = '/Users/dprusak/DATA/IDE/maiSoft/maiTerm/src/lib/utils/filePathDetector.ts';
    const buf = makeBuffer(
      [
        { spans: [{ text: full.slice(0, cols) }], isWrapped: false },
        { spans: [{ text: full.slice(cols) }], isWrapped: true },
      ],
      cols,
    );

    const links = detectFileLinks(buf, 2, cols);
    expect(links).toHaveLength(1);
    expect(links[0].text).toBe(full);
  });

  it('handles a raw full-width wrap where the space spills to col 0 of the next line', () => {
    const cols = 45;
    const row1 = 'See /Users/dprusak/Library/Application       '.slice(0, 38);
    // Exact full-width row ending with Application, next row starts with 1 space
    const fullRow1 = 'Path is /Users/dprusak/Library/Application';
    const buf = makeBuffer(
      [
        fullRow1,
        ' Support/com.aiterm.app/foo.png',
      ],
      fullRow1.length,
    );
    void row1;

    const links = detectFileLinks(buf, 1, fullRow1.length);
    expect(links).toHaveLength(1);
    expect(links[0].text).toBe('/Users/dprusak/Library/Application Support/com.aiterm.app/foo.png');
  });

  it('handles single-line paths with spaces (unstyled, styled, quoted, and backslash-escaped)', () => {
    const cols = 200;
    const expected = '/Users/dprusak/Library/Application Support/com.aiterm.app/foo.png';

    // Unstyled
    const buf1 = makeBuffer([`Saved at ${expected}. Done.`], cols);
    expect(detectFileLinks(buf1, 1, cols)).toEqual([
      {
        text: expected,
        range: { start: { x: 10, y: 1 }, end: { x: 9 + expected.length, y: 1 } },
      },
    ]);

    // Styled inline code with spaced basename
    const spacedFile = '/Users/dprusak/My Folder/My Photo.png';
    const buf2 = makeBuffer(
      [{ spans: [{ text: 'Open ' }, { text: spacedFile, fg: ACCENT }, { text: ' now.' }] }],
      cols,
    );
    expect(detectFileLinks(buf2, 1, cols)[0].text).toBe(spacedFile);

    // Quoted path (and two separate quoted paths on the same line)
    const buf3 = makeBuffer([`open "${spacedFile}" and "/Users/dprusak/My Folder/Other Photo.png"`], cols);
    expect(detectFileLinks(buf3, 1, cols).map((l) => l.text)).toEqual([
      spacedFile,
      '/Users/dprusak/My Folder/Other Photo.png',
    ]);

    // Backslash-escaped space
    const escaped = '/Users/dprusak/Library/Application\\ Support/com.aiterm.app/foo.png';
    const buf4 = makeBuffer([`cat ${escaped}`], cols);
    expect(detectFileLinks(buf4, 1, cols)[0].text).toBe(expected);

    // Multiple spaced directory segments
    const icloud = '/Users/me/Library/Mobile Documents/iCloud Drive/notes.md';
    const buf5 = makeBuffer([`See ${icloud} for details`], cols);
    expect(detectFileLinks(buf5, 1, cols)[0].text).toBe(icloud);
  });

  it('handles wrapped paths inside parentheses and quotes', () => {
    const cols = 60;
    const buf = makeBuffer(
      [
        'See (/Users/dprusak/Library/Application',
        'Support/com.aiterm.app/accounts/foo.png).',
      ],
      cols,
    );
    const links = detectFileLinks(buf, 1, cols);
    expect(links).toHaveLength(1);
    expect(links[0].text).toBe('/Users/dprusak/Library/Application Support/com.aiterm.app/accounts/foo.png');
    expect(links[0].range).toEqual({
      start: { x: 6, y: 1 },
      end: { x: 39, y: 2 },
    });
  });

  it('handles file extension split across wrap boundary (App.ts + x -> App.tsx)', () => {
    const line1 = '/Users/dprusak/DATA/IDE/maiSoft/maiTerm/src/components/App.ts';
    const line2 = 'x and more text';
    const cols = line1.length;
    const buf = makeBuffer([line1, line2], cols);

    const links = detectFileLinks(buf, 1, cols);
    expect(links).toHaveLength(1);
    expect(links[0].text).toBe('/Users/dprusak/DATA/IDE/maiSoft/maiTerm/src/components/App.tsx');
  });

  it('does NOT merge two separate files on consecutive lines', () => {
    const cols = 80;
    const buf = makeBuffer(
      [
        '/Users/dprusak/src/foo.ts',
        '/Users/dprusak/src/bar.ts',
        'src/lib/utils/filePathDetector.ts',
        'src/lib/utils/openFile.ts',
        { spans: [{ text: '/Users/dprusak/a.ts', fg: ACCENT }] },
        { spans: [{ text: '/Users/dprusak/b.ts', fg: ACCENT }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/Users/dprusak/src/foo.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['/Users/dprusak/src/bar.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['src/lib/utils/filePathDetector.ts']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['src/lib/utils/openFile.ts']);
    expect(detectFileLinks(buf, 5, cols).map((l) => l.text)).toEqual(['/Users/dprusak/a.ts']);
    expect(detectFileLinks(buf, 6, cols).map((l) => l.text)).toEqual(['/Users/dprusak/b.ts']);
  });

  it('does NOT merge prose following a path that ends right at the terminal width', () => {
    const row1a = 'I updated the file /Users/dprusak/DATA/IDE/maiTerm/README.md';
    const buf1 = makeBuffer([row1a, 'and pushed the branch.'], row1a.length);
    const links1 = detectFileLinks(buf1, 1, row1a.length);
    expect(links1.map((l) => l.text)).toEqual(['/Users/dprusak/DATA/IDE/maiTerm/README.md']);

    const row1b = 'Check the directory /Users/dprusak/DATA/IDE/maiDoc';
    const buf2 = makeBuffer([row1b, 'to see the generated files.'], row1b.length);
    const links2 = detectFileLinks(buf2, 1, row1b.length);
    expect(links2.map((l) => l.text)).toEqual(['/Users/dprusak/DATA/IDE/maiDoc']);
  });

  it('does NOT merge two-argument shell commands like cp or ln', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        'cp /tmp/foo src/bar.ts',
        'ln -sf /opt/homebrew/bin/node bin/node',
      ],
      cols,
    );
    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/tmp/foo', 'src/bar.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['/opt/homebrew/bin/node', 'bin/node']);
  });

  it('does NOT swallow prose in styled commands or whole-line colored errors', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        { spans: [{ text: 'Run ' }, { text: 'cp /Users/me/a.ts /Users/me/b.ts', fg: ACCENT }] },
        { spans: [{ text: 'Run ' }, { text: 'open src/app.ts', fg: ACCENT }] },
        { spans: [{ text: '/Users/dprusak/dir is not found', fg: GREEN }] },
        { spans: [{ text: '/Users/dprusak/dir failed with error.log', fg: GREEN }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/Users/me/a.ts', '/Users/me/b.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['/Users/dprusak/dir']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['/Users/dprusak/dir', 'error.log']);
  });

  it('strips :line:col suffixes from styled inline-code paths', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        {
          spans: [
            { text: 'See ' },
            { text: 'src/lib/utils/filePathDetector.ts:94:5', fg: ACCENT },
            { text: ' for details.' },
          ],
        },
      ],
      cols,
    );
    const links = detectFileLinks(buf, 1, cols);
    expect(links).toHaveLength(1);
    expect(links[0].text).toBe('src/lib/utils/filePathDetector.ts');
    expect(links[0].range).toEqual({ start: { x: 5, y: 1 }, end: { x: 37, y: 1 } });
  });

  it('does NOT match URLs as file paths', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        'Visit https://example.com/foo/bar.png and http://localhost:3000/api/v1 now.',
      ],
      cols,
    );
    expect(detectFileLinks(buf, 1, cols)).toEqual([]);
  });

  it('computes exact 1-based inclusive cell columns after wide emoji', () => {
    const cols = 80;
    // 🔍 occupies cols 0..1 (width 2), space is col 2, /Users/me/a.ts starts at col 3 (1-based x=4)
    const buf = makeBuffer(['🔍 /Users/me/a.ts.'], cols);
    const links = detectFileLinks(buf, 1, cols);
    expect(links).toHaveLength(1);
    expect(links[0].text).toBe('/Users/me/a.ts');
    expect(links[0].range).toEqual({
      start: { x: 4, y: 1 },
      end: { x: 17, y: 1 },
    });
  });

  it('supports SvelteKit +page.svelte, scoped @pkg paths, dotfiles, and known filenames', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        'Edit src/routes/+page.svelte and node_modules/@xterm/xterm/lib/xterm.js and .gitignore and Makefile',
      ],
      cols,
    );
    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual([
      'src/routes/+page.svelte',
      'node_modules/@xterm/xterm/lib/xterm.js',
      '.gitignore',
      'Makefile',
    ]);
  });

  // --- Regression tests for Round 1 code review findings ---

  it('does NOT split multi-colored paths from fd/vitest/rg/grep (Finding #1)', () => {
    const cols = 120;
    const DIM = 0x565f89;
    const RED = 0xf7768e;
    const MAGENTA = 0xbb9af7;

    const buf = makeBuffer(
      [
        // fd/vitest dimmed dir + default filename
        { spans: [{ text: 'src/lib/utils/', fg: DIM }, { text: 'filePathDetector.ts' }] },
        // fd/eza dir in one color + filename in another color
        { spans: [{ text: 'src/lib/utils/', fg: ACCENT }, { text: 'screenshot.png', fg: MAGENTA }] },
        // rg/grep highlighting match inside a path
        { spans: [{ text: 'Checking /Users/me/proj/my' }, { text: 'app.ts', fg: RED }] },
        { spans: [{ text: '/Users/me/proj/' }, { text: 'lib/utils', fg: RED }, { text: '/openFile.ts' }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['src/lib/utils/filePathDetector.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['src/lib/utils/screenshot.png']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['/Users/me/proj/myapp.ts']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['/Users/me/proj/lib/utils/openFile.ts']);
  });

  it('does NOT concatenate consecutive independent styled or near-edge path lines (Finding #2)', () => {
    // 2a: colored relative paths >= 40 chars and non-allowlisted extensions
    const bufA = makeBuffer(
      [
        { spans: [{ text: 'src/lib/components/terminal/TerminalPane.svelte', fg: ACCENT }] },
        { spans: [{ text: 'src/lib/components/terminal/TerminalTabs.svelte', fg: ACCENT }] },
        { spans: [{ text: '/Users/dprusak/DATA/IDE/maiTerm/api/schema.graphql', fg: ACCENT }] },
        { spans: [{ text: '/Users/dprusak/DATA/IDE/maiTerm/api/models.graphql', fg: ACCENT }] },
      ],
      120,
    );
    expect(detectFileLinks(bufA, 1, 120).map((l) => l.text)).toEqual(['src/lib/components/terminal/TerminalPane.svelte']);
    expect(detectFileLinks(bufA, 2, 120).map((l) => l.text)).toEqual(['src/lib/components/terminal/TerminalTabs.svelte']);
    expect(detectFileLinks(bufA, 3, 120).map((l) => l.text)).toEqual(['/Users/dprusak/DATA/IDE/maiTerm/api/schema.graphql']);
    expect(detectFileLinks(bufA, 4, 120).map((l) => l.text)).toEqual(['/Users/dprusak/DATA/IDE/maiTerm/api/models.graphql']);

    // 2b: colored dir listings, ./ paths, dotfiles, extensionless dirs
    const bufB = makeBuffer(
      [
        { spans: [{ text: 'src/', fg: ACCENT }] },
        { spans: [{ text: 'docs/', fg: ACCENT }] },
        { spans: [{ text: 'website/', fg: ACCENT }] },
        { spans: [{ text: './foo.ts', fg: ACCENT }] },
        { spans: [{ text: './bar.ts', fg: ACCENT }] },
        { spans: [{ text: '.bashrc', fg: ACCENT }] },
        { spans: [{ text: '.zshrc', fg: ACCENT }] },
        { spans: [{ text: '/Users/me/dir1', fg: ACCENT }] },
        { spans: [{ text: '/Users/me/dir2', fg: ACCENT }] },
      ],
      80,
    );
    // Colored bare dir names (`src/`, `docs/`, `website/`) must NOT be glued into `src/docs/website/`
    expect(detectFileLinks(bufB, 1, 80)).toEqual([]);
    expect(detectFileLinks(bufB, 2, 80)).toEqual([]);
    expect(detectFileLinks(bufB, 3, 80)).toEqual([]);
    expect(detectFileLinks(bufB, 4, 80).map((l) => l.text)).toEqual(['./foo.ts']);
    expect(detectFileLinks(bufB, 5, 80).map((l) => l.text)).toEqual(['./bar.ts']);
    expect(detectFileLinks(bufB, 6, 80).map((l) => l.text)).toEqual(['.bashrc']);
    expect(detectFileLinks(bufB, 8, 80).map((l) => l.text)).toEqual(['/Users/me/dir1']);

    // 2c & 2d: near-edge (cols-2 / cols-1) styled & unstyled completed files
    const p1 = '/Users/dprusak/DATA/IDE/maiTerm/src/lib/utils/openFile.ts';
    const p2 = '/Users/dprusak/DATA/IDE/maiTerm/src/lib/utils/pathForm.ts';
    const bufC = makeBuffer(
      [
        { spans: [{ text: '  ' }, { text: p1, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: p2, fg: ACCENT }] },
      ],
      p1.length + 3,
    );
    expect(detectFileLinks(bufC, 1, p1.length + 3).map((l) => l.text)).toEqual([p1]);
    expect(detectFileLinks(bufC, 2, p1.length + 3).map((l) => l.text)).toEqual([p2]);

    const bufD = makeBuffer([p1, p2], p1.length + 2);
    expect(detectFileLinks(bufD, 1, p1.length + 2).map((l) => l.text)).toEqual([p1]);
    expect(detectFileLinks(bufD, 2, p1.length + 2).map((l) => l.text)).toEqual([p2]);

    const bufE = makeBuffer([p1, 'src/lib/utils/pathForm.ts'], p1.length + 2);
    expect(detectFileLinks(bufE, 1, p1.length + 2).map((l) => l.text)).toEqual([p1]);
    expect(detectFileLinks(bufE, 2, p1.length + 2).map((l) => l.text)).toEqual(['src/lib/utils/pathForm.ts']);
  });

  it('strips trailing punctuation, :line suffixes, and separates delimiter-joined styled tokens (Finding #3)', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: 'src/app.ts:42.', fg: ACCENT }] },
        { spans: [{ text: 'See ' }, { text: 'src/app.ts:42:5:', fg: ACCENT }] },
        { spans: [{ text: 'See ' }, { text: 'package.json:', fg: ACCENT }, { text: ' ok' }] },
        { spans: [{ text: 'See ' }, { text: 'Makefile,', fg: ACCENT }, { text: ' foo.ts?' }] },
        { spans: [{ text: 'See ' }, { text: 'foo.ts)', fg: ACCENT }] },
        { spans: [{ text: 'Host ' }, { text: 'user@host:/home/me/a.ts', fg: ACCENT }] },
        { spans: [{ text: 'Err ' }, { text: 'error:/tmp/a.ts', fg: ACCENT }] },
        { spans: [{ text: 'Both ' }, { text: 'a/b.ts,c/d.ts', fg: ACCENT }] },
        { spans: [{ text: 'Both ' }, { text: '(a/dir),(c/dir)', fg: ACCENT }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['package.json']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['Makefile', 'foo.ts']);
    expect(detectFileLinks(buf, 5, cols).map((l) => l.text)).toEqual(['foo.ts']);
    expect(detectFileLinks(buf, 6, cols).map((l) => l.text)).toEqual(['/home/me/a.ts']);
    expect(detectFileLinks(buf, 7, cols).map((l) => l.text)).toEqual(['/tmp/a.ts']);
    expect(detectFileLinks(buf, 8, cols).map((l) => l.text)).toEqual(['a/b.ts', 'c/d.ts']);
    expect(detectFileLinks(buf, 9, cols).map((l) => l.text)).toEqual(['a/dir', 'c/dir']);
  });

  it('does NOT over-merge multi-word styled spans, tabular rows, or inline commands (Finding #4)', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        { spans: [{ text: 'Refs: ' }, { text: 'src/a.ts:10:5 src/b.ts:20:3', fg: ACCENT }] },
        { spans: [{ text: 'Run ' }, { text: './node_modules/.bin/vitest src/foo.test.ts', fg: ACCENT }] },
        { spans: [{ text: 'src/dir     src/file.ts', fg: GREEN }] },
        { spans: [{ text: '/Users/dprusak/dir failed src/error.log', fg: GREEN }] },
        { spans: [{ text: 'src/old/dir → src/new/file.ts', fg: GREEN }] },
        { spans: [{ text: 'Note: ' }, { text: 'src/foo/bar imports baz.ts', fg: ACCENT }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['src/a.ts', 'src/b.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['./node_modules/.bin/vitest', 'src/foo.test.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['src/dir', 'src/file.ts']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['/Users/dprusak/dir', 'src/error.log']);
    expect(detectFileLinks(buf, 5, cols).map((l) => l.text)).toEqual(['src/old/dir', 'src/new/file.ts']);
    expect(detectFileLinks(buf, 6, cols).map((l) => l.text)).toEqual(['src/foo/bar', 'baz.ts']);
  });

  it('stitches 3+ line wraps with spilledLeadingSpace when hovering any of the 3 rows (Finding #5)', () => {
    const row0 = 'Path is /Users/dprusak/Library/Application';
    const cols = row0.length; // 42
    const row1 = ' Support/com.aiterm.app/accounts/claude/aa';
    const row2 = 'bbbbbbbbbbbb/tool-results/screenshot.png';
    const expected = '/Users/dprusak/Library/Application Support/com.aiterm.app/accounts/claude/aabbbbbbbbbbbb/tool-results/screenshot.png';

    const buf = makeBuffer([row0, row1, row2], cols);
    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(expected);
      expect(links[0].range).toEqual({
        start: { x: 9, y: 1 },
        end: { x: row2.length, y: 3 },
      });
    }
  });

  it('handles native isWrapped wide-char wrap spacers and multi-space padding accurately (Finding #6)', () => {
    // Wide char wrapped early: cols = 15, `/Users/me/dir/` is 14 cols, col 14 blank spacer,
    // next row starts with 2-cell CJK `中`
    const colsA = 15;
    const bufA = makeBuffer(
      [
        { spans: [{ text: '/Users/me/dir/' }], isWrapped: false },
        { spans: [{ text: '中文.md' }], isWrapped: true },
      ],
      colsA,
    );
    expect(detectFileLinks(bufA, 1, colsA).map((l) => l.text)).toEqual(['/Users/me/dir/中文.md']);

    // Multi-space padding (e.g. printf "%-40s%s") must NOT collapse to 1 space and merge
    const colsB = 40;
    const bufB = makeBuffer(
      [
        { spans: [{ text: '/Users/me/Application' }], isWrapped: false },
        { spans: [{ text: 'Support/foo.png' }], isWrapped: true },
      ],
      colsB,
    );
    expect(detectFileLinks(bufB, 1, colsB).map((l) => l.text)).toEqual(['/Users/me/Application']);
    expect(detectFileLinks(bufB, 2, colsB).map((l) => l.text)).toEqual(['Support/foo.png']);
  });

  it('handles contractions before single-quoted paths and nested quotes in Pass 2 (Finding #7)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        "Don't edit '/Users/me/My Folder/My Photo.png' directly",
        "It's in '/Users/me/My Folder/a.png' and '/Users/me/My Folder/b.png'",
        "I've saved 'docs/My Notes/plan.md' here.",
        `Error: "cannot open '/Users/me/My Folder/My Photo.png' now"`,
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/Users/me/My Folder/My Photo.png']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual([
      '/Users/me/My Folder/a.png',
      '/Users/me/My Folder/b.png',
    ]);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['docs/My Notes/plan.md']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['/Users/me/My Folder/My Photo.png']);
  });

  it('stops Pass 3 space-continuation before ?/!, prose and/or, and shell multi-arg commands (Finding #8)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        'Is /Users/me/Library/Application Support/foo.png?',
        'See /Users/me/Library/Application Support/foo.png!',
        'Check /Users/me/project and/or run tests',
        'ls /Users/me/dir src/app.ts',
        'rm -rf /tmp/build dist/out',
        'diff -U 3 /tmp/a src/b.ts',
        'rsync -e ssh /tmp/a dest/b',
        'git add /tmp/dir src/a.ts',
        'cp /tmp/a /tmp/b src/c.ts',
        'tar -cf /tmp/out src/a.ts',
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/Users/me/Library/Application Support/foo.png']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['/Users/me/Library/Application Support/foo.png']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['/Users/me/project', 'and/or']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['/Users/me/dir', 'src/app.ts']);
    expect(detectFileLinks(buf, 5, cols).map((l) => l.text)).toEqual(['/tmp/build', 'dist/out']);
    expect(detectFileLinks(buf, 6, cols).map((l) => l.text)).toEqual(['/tmp/a', 'src/b.ts']);
    expect(detectFileLinks(buf, 7, cols).map((l) => l.text)).toEqual(['/tmp/a', 'dest/b']);
    expect(detectFileLinks(buf, 8, cols).map((l) => l.text)).toEqual(['/tmp/dir', 'src/a.ts']);
    expect(detectFileLinks(buf, 9, cols).map((l) => l.text)).toEqual(['/tmp/a', '/tmp/b', 'src/c.ts']);
    expect(detectFileLinks(buf, 10, cols).map((l) => l.text)).toEqual(['/tmp/out', 'src/a.ts']);
  });

  it('does NOT match CLI flags with slashes or +/- as relative file paths (Finding #9)', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        'gcc -I/usr/include -L/usr/lib main.c',
        'foo --config/bar tolerance +/- 5%',
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['main.c']);
    expect(detectFileLinks(buf, 2, cols)).toEqual([]);
  });

  it('skips path-like substrings inside URLs with commas, parens, or assignments', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        'url=https://example.com:8080/api/v1',
        'https://cdn.example.com/image/upload/w_800,h_600/photo.png',
        'https://example.com/docs/(a/guide.md)',
        's3://my-bucket/a,b/data.csv',
        'url:https://example.com:8080/api/v1',
        'link:https://cdn.example.com/w_800,h_600/photo.png',
      ],
      cols,
    );

    for (let i = 1; i <= 6; i++) {
      expect(detectFileLinks(buf, i, cols)).toEqual([]);
    }
  });

  // --- Regression tests for Round 2 code review findings ---

  it('does NOT mis-pair closing quotes preceded by punctuation in Pass 2 (Round 2 #1)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        'echo "label:" /Users/me/a.ts "docs/My Notes/plan.md"',
        'echo "label:" src/a src/b.ts "done"',
        "printf 'prefix: ' src/a src/b.ts 'end'",
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual([
      'docs/My Notes/plan.md',
      '/Users/me/a.ts',
    ]);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['src/a', 'src/b.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['src/a', 'src/b.ts']);
  });

  it('unwraps outer wrappers combined with trailing punctuation or inner spaces (Round 2 #2)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: '(src/app.ts).', fg: ACCENT }] },
        { spans: [{ text: 'See ' }, { text: '"src/app.ts",', fg: ACCENT }] },
        { spans: [{ text: 'See ' }, { text: "'src/app.ts'.", fg: ACCENT }] },
        { spans: [{ text: 'See ' }, { text: '[src/app.ts]:', fg: ACCENT }] },
        { spans: [{ text: 'See ' }, { text: '( /Users/me/a.ts )', fg: ACCENT }] },
        `Error: '"/Users/me/My Folder/a.png",'`,
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(buf, 5, cols).map((l) => l.text)).toEqual(['/Users/me/a.ts']);
    expect(detectFileLinks(buf, 6, cols).map((l) => l.text)).toEqual(['/Users/me/My Folder/a.png']);
  });

  it('stitches 3-line and 4-line narrow-column inline-code paths with no trailing prose (Round 2 #3)', () => {
    const cols = 200;
    const line1Prefix = '  The screenshot is at ';
    const line1Path = '/Users/dprusak/Library/Application';
    const line2Path =
      'Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88c';
    const line3Path = 'd-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png';

    // 3-line: Row 2 has NO trailing default-styled prose (so Row 1 & Row 2 are both wholeLineStyled)
    const buf3 = makeBuffer(
      [
        { spans: [{ text: line1Prefix }, { text: line1Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line2Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: line3Path, fg: ACCENT }] },
      ],
      cols,
    );
    for (const lineNum of [1, 2, 3]) {
      const links = detectFileLinks(buf3, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(FULL_SCREENSHOT_PATH);
    }

    // 4-line: two consecutive space-free middle rows (both wholeLineStyled) inside 200-col terminal
    const seg2 = 'Support/com.aiterm.app/accounts/claude/41a5f5f2-89a3-4288-b6d4-7924497e8c0c';
    const seg3 = '/projects/-Users-dprusak-DATA-IDE-maiServer/595f16bd-4271-4478-88c';
    const seg4 = 'd-df225849efbd/tool-results/mcp-maiterm-blob-1796160929080-hzntgr.png';
    const buf4 = makeBuffer(
      [
        { spans: [{ text: line1Prefix }, { text: line1Path, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: seg2, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: seg3, fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: seg4, fg: ACCENT }] },
      ],
      cols,
    );
    for (const lineNum of [1, 2, 3, 4]) {
      const links = detectFileLinks(buf4, lineNum, cols);
      expect(links).toHaveLength(1);
      expect(links[0].text).toBe(FULL_SCREENSHOT_PATH);
    }
  });

  it('recognizes multi-word prompts, sudo, and chained commands in Pass 3 (Round 2 #4)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        'dprusak@MacBook-Pro maiTerm % cp /Users/me/Foo Bar/baz.ts',
        'sudo cp /Users/me/Foo Bar/baz.ts',
        'echo ok && cp /Users/me/Foo Bar/baz.ts',
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/Users/me/Foo', 'Bar/baz.ts']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['/Users/me/Foo', 'Bar/baz.ts']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['/Users/me/Foo', 'Bar/baz.ts']);
  });

  it('does NOT concat near-edge lines ending short of cols (Round 2 #5)', () => {
    // server.js at col 40 of 42 + "on the dev branch." must NOT become server.json
    const row0 = 'Updated /Users/me/DATA/IDE/app/server.js';
    const bufA = makeBuffer([row0, 'on the dev branch.'], row0.length + 2);
    expect(detectFileLinks(bufA, 1, row0.length + 2).map((l) => l.text)).toEqual([
      '/Users/me/DATA/IDE/app/server.js',
    ]);

    // Non-allowlisted extension (.graphql) at cols-2 + next relative path
    const g1 = 'src/lib/components/terminal/api/schema.graphql';
    const g2 = 'src/lib/components/terminal/api/models.graphql';
    const bufB = makeBuffer([g1, g2], g1.length + 2);
    expect(detectFileLinks(bufB, 1, g1.length + 2).map((l) => l.text)).toEqual([g1]);
    expect(detectFileLinks(bufB, 2, g1.length + 2).map((l) => l.text)).toEqual([g2]);

    // Extensionless directory at cols-2 + ./bar.ts, ~/bar.ts, ../bar.ts, and/or
    const dir = '/Users/me/DATA/IDE/maiTerm/docs';
    for (const nextLine of ['./bar.ts', '~/bar.ts', '../bar.ts', 'and/or see README']) {
      const bufC = makeBuffer([dir, nextLine], dir.length + 2);
      expect(detectFileLinks(bufC, 1, dir.length + 2).map((l) => l.text)).toEqual([dir]);
    }
  });

  it('does NOT merge /bin/node index.js styled commands into one path (Pre-existing #1 & Round 3 #5)', () => {
    const cols = 120;
    const buf = makeBuffer(
      [
        { spans: [{ text: 'Run ' }, { text: '/opt/homebrew/bin/node index.js', fg: ACCENT }] },
        { spans: [{ text: 'Run ' }, { text: '/bin/sh build.sh', fg: ACCENT }] },
        { spans: [{ text: 'Run ' }, { text: '/Users/me/venv/bin/python app.py', fg: ACCENT }] },
        { spans: [{ text: 'Run ' }, { text: '/opt/homebrew/bin/node tools/build.ts', fg: ACCENT }] },
        { spans: [{ text: 'Run ' }, { text: '/Users/me/proj/node_modules/.bin/tsc index.ts', fg: ACCENT }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(['/opt/homebrew/bin/node', 'index.js']);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(['/bin/sh', 'build.sh']);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual(['/Users/me/venv/bin/python', 'app.py']);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual(['/opt/homebrew/bin/node', 'tools/build.ts']);
    expect(detectFileLinks(buf, 5, cols).map((l) => l.text)).toEqual([
      '/Users/me/proj/node_modules/.bin/tsc',
      'index.ts',
    ]);
  });

  // --- Regression tests for Round 3 code review findings ---

  it('preserves mid-extension, compound-extension, and dotted-dir wraps (Round 3 #1)', () => {
    // Full-width unstyled mid-extension wraps
    const cases: Array<[string, string]> = [
      ['/Users/dprusak/DATA/IDE/maiTerm/src/lib/utils/filePathDetector.te', 'st.ts'],
      ['/Users/dprusak/DATA/IDE/maiTerm/src/lib/stores/workspaces.sv', 'elte.ts'],
      ['/Users/dprusak/Library/Application Support/com.aiterm.ap', 'p/accounts/foo.png'],
      ['/Users/dprusak/DATA/IDE/maiTerm/api/schema.graph', 'ql'],
    ];
    for (const [r1, r2] of cases) {
      const buf = makeBuffer([r1, r2], r1.length);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, r1.length).map((l) => l.text)).toEqual([r1 + r2]);
      }
    }

    // Narrow-column inline-code wraps landing on `.dev`, `.sv`, or `.ts`+`x`
    const cols = 200;
    const bufDev = makeBuffer(
      [
        { spans: [{ text: '  The file is at ' }, { text: '/Users/dprusak/Library/Application', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Support/very-long-directory-name/com.aiterm.dev', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: '/accounts/foo.png', fg: ACCENT }] },
      ],
      cols,
    );
    for (const lineNum of [1, 2, 3]) {
      expect(detectFileLinks(bufDev, lineNum, cols).map((l) => l.text)).toEqual([
        '/Users/dprusak/Library/Application Support/very-long-directory-name/com.aiterm.dev/accounts/foo.png',
      ]);
    }

    const bufSv = makeBuffer(
      [
        { spans: [{ text: '  The file is at ' }, { text: '/Users/dprusak/Library/Application', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Support/com.aiterm.app/src/components/TerminalPane.sv', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'elte', fg: ACCENT }] },
      ],
      cols,
    );
    for (const lineNum of [1, 2, 3]) {
      expect(detectFileLinks(bufSv, lineNum, cols).map((l) => l.text)).toEqual([
        '/Users/dprusak/Library/Application Support/com.aiterm.app/src/components/TerminalPane.svelte',
      ]);
    }

    const bufTsx = makeBuffer(
      [
        { spans: [{ text: '  The file is at ' }, { text: '/Users/dprusak/Library/Application', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Support/com.aiterm.app/src/components/App.ts', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'x', fg: ACCENT }] },
      ],
      cols,
    );
    for (const lineNum of [1, 2, 3]) {
      expect(detectFileLinks(bufTsx, lineNum, cols).map((l) => l.text)).toEqual([
        '/Users/dprusak/Library/Application Support/com.aiterm.app/src/components/App.tsx',
      ]);
    }
  });

  it('does NOT leak inOpenedInlineSpan across unjoined row boundaries (Round 3 #2)', () => {
    const cols = 200;
    const buf = makeBuffer(
      [
        { spans: [{ text: '  Files in ' }, { text: '/Users/me/Library/Application', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Support/com.aiterm.app/accounts/claude/dir1', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: '/Users/me/DATA/IDE/maiTerm/src/lib/utils/dir2', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'src/lib/components/terminal/TerminalPane.svelte', fg: ACCENT }] },
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual([
      '/Users/me/Library/Application Support/com.aiterm.app/accounts/claude/dir1',
    ]);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual([
      '/Users/me/DATA/IDE/maiTerm/src/lib/utils/dir2',
    ]);
    expect(detectFileLinks(buf, 4, cols).map((l) => l.text)).toEqual([
      'src/lib/components/terminal/TerminalPane.svelte',
    ]);
  });

  it('keeps upward and downward walks symmetric on short/spaced middle inline rows (Round 3 #3)', () => {
    const cols = 200;
    const buf = makeBuffer(
      [
        { spans: [{ text: '  The file is at ' }, { text: '/Users/dprusak/Library/Mobile', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Documents/iCloud', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Drive/projects/app/notes.md', fg: ACCENT }] },
      ],
      cols,
    );

    for (const lineNum of [1, 2, 3]) {
      expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([
        '/Users/dprusak/Library/Mobile Documents/iCloud Drive/projects/app/notes.md',
      ]);
    }
  });

  it('does NOT treat Markdown bullets or diff deletions as shell commands (Round 3 #4)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        '- open /Users/me/Library/Application Support/com.aiterm.app/foo.png',
        '- file /Users/me/Library/Application Support/com.aiterm.app/foo.png',
      ],
      cols,
    );

    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual([
      '/Users/me/Library/Application Support/com.aiterm.app/foo.png',
    ]);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual([
      '/Users/me/Library/Application Support/com.aiterm.app/foo.png',
    ]);
  });

  it('handles wide-char wrap spacers on styled and indented non-isWrapped rows (Round 3 #6)', () => {
    // Inline styled wide-char wrap spacer
    const colsA = 19;
    const bufA = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: '/Users/me/dir/', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: '中文.md', fg: ACCENT }], isWrapped: false },
      ],
      colsA,
    );
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufA, lineNum, colsA).map((l) => l.text)).toEqual(['/Users/me/dir/中文.md']);
    }

    // Indented unstyled wide-char wrap spacer
    const colsB = 21;
    const bufB = makeBuffer(
      [
        { spans: [{ text: '  See /Users/me/dir/' }], isWrapped: false },
        { spans: [{ text: '  中文.md' }], isWrapped: false },
      ],
      colsB,
    );
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufB, lineNum, colsB).map((l) => l.text)).toEqual(['/Users/me/dir/中文.md']);
    }
  });

  it('handles double-quoted spaced paths inside backticks (Pre-existing backtick boundary)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        '`"/Users/me/My Folder/My Photo.png" is missing`',
        'Edit `src/lib/utils/filePathDetector.ts` now and Check {src/app.ts}',
      ],
      cols,
    );
    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual([
      '/Users/me/My Folder/My Photo.png',
    ]);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual([
      'src/lib/utils/filePathDetector.ts',
      'src/app.ts',
    ]);
  });

  // --- Regression tests for Round 4 code review findings ---

  it('keeps non-allowlisted extensions (.swift, .graphql) separate across spaces and exact-cols wraps (Round 4 #1)', () => {
    const cols = 140;
    const bufSingle = makeBuffer(
      [
        'Compare /Users/me/ios/ContentView.swift Features/Home.swift',
        'Diff /Users/me/api/Schema.graphql Queries/User.graphql',
      ],
      cols,
    );
    expect(detectFileLinks(bufSingle, 1, cols).map((l) => l.text)).toEqual([
      '/Users/me/ios/ContentView.swift',
      'Features/Home.swift',
    ]);
    expect(detectFileLinks(bufSingle, 2, cols).map((l) => l.text)).toEqual([
      '/Users/me/api/Schema.graphql',
      'Queries/User.graphql',
    ]);

    // Exact-cols consecutive .graphql relative paths
    const g1 = 'src/lib/components/terminal/api/schema.graphql';
    const g2 = 'src/lib/components/terminal/api/models.graphql';
    const bufExact = makeBuffer([g1, g2], g1.length);
    expect(detectFileLinks(bufExact, 1, g1.length).map((l) => l.text)).toEqual([g1]);
    expect(detectFileLinks(bufExact, 2, g1.length).map((l) => l.text)).toEqual([g2]);
  });

  it('does NOT open bogus spans on Markdown double-backtick inline code or triple-backtick fences (Round 4 #2)', () => {
    const cols = 140;
    const buf1 = makeBuffer(['Check ``old`` /Users/me/dir report.md ``new``'], cols);
    expect(detectFileLinks(buf1, 1, cols).map((l) => l.text)).toEqual(['/Users/me/dir', 'report.md']);

    const buf2 = makeBuffer(['``` /Users/me/dir', 'report.md ```'], cols);
    expect(detectFileLinks(buf2, 1, cols).map((l) => l.text)).toEqual(['/Users/me/dir']);
    expect(detectFileLinks(buf2, 2, cols).map((l) => l.text)).toEqual(['report.md']);
  });

  it('keeps upward/downward inline-span symmetry across spilledLeadingSpace and openers below topRow (Round 4 #3)', () => {
    // 4-line inline span with intermediate spilledLeadingSpace row
    const colsA = 45;
    const bufA = makeBuffer(
      [
        { spans: [{ text: '  Path: ' }, { text: '/Users/me/dir12/very-long/Application', fg: ACCENT }] },
        { spans: [{ text: '   ' }, { text: 'Support/com.aiterm.app/accounts/claude/aaa', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'bbbbbbbb/iCloud', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Drive/screenshot.png', fg: ACCENT }] },
      ],
      colsA,
    );
    const expectedA =
      '/Users/me/dir12/very-long/Application Support/com.aiterm.app/accounts/claude/aaabbbbbbbb/iCloud Drive/screenshot.png';
    for (const lineNum of [1, 2, 3, 4]) {
      expect(detectFileLinks(bufA, lineNum, colsA).map((l) => l.text)).toEqual([expectedA]);
    }

    // Inline span opened on Row 2 (below wrapped default prose Row 1)
    const colsB = 45;
    const bufB = makeBuffer(
      [
        { spans: [{ text: 'Saved the captured screenshot file right here' }], isWrapped: false },
        { spans: [{ text: 'at ' }, { text: '/Users/dprusak/Library/Mobile', fg: ACCENT }], isWrapped: true },
        { spans: [{ text: 'Documents/iCloud', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: 'Drive/projects/app/notes.md', fg: ACCENT }], isWrapped: false },
      ],
      colsB,
    );
    const expectedB = '/Users/dprusak/Library/Mobile Documents/iCloud Drive/projects/app/notes.md';
    for (const lineNum of [2, 3, 4]) {
      expect(detectFileLinks(bufB, lineNum, colsB).map((l) => l.text)).toEqual([expectedB]);
    }
  });

  it('handles multi-colored wide-char wrap spacers and split extensions with :line:col suffixes (Round 4 Nit & Pre-existing)', () => {
    // Multi-colored wide-char wrap spacer (fd/eza dim dir + default CJK filename)
    const DIM = 0x565f89;
    const colsA = 15;
    const bufA = makeBuffer(
      [
        { spans: [{ text: '/Users/me/dir/', fg: DIM }], isWrapped: false },
        { spans: [{ text: '中文.md' }], isWrapped: false },
      ],
      colsA,
    );
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufA, lineNum, colsA).map((l) => l.text)).toEqual(['/Users/me/dir/中文.md']);
    }

    // Split extension followed by :line:col (`App.ts` + `x:42:5`)
    const line1 = '/Users/dprusak/DATA/IDE/maiSoft/maiTerm/src/components/App.ts';
    const line2 = 'x:42:5 error TS2304';
    const bufB = makeBuffer([line1, line2], line1.length);
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufB, lineNum, line1.length).map((l) => l.text)).toEqual([
        '/Users/dprusak/DATA/IDE/maiSoft/maiTerm/src/components/App.tsx',
      ]);
    }
  });

  // --- Regression tests for Round 5 code review findings ---

  it('keeps non-allowlisted extensions (.swift, .graphql) separate in Pass 1 styled and Pass 2 quoted spans (Round 5 #1)', () => {
    const cols = 140;
    const buf = makeBuffer(
      [
        { spans: [{ text: 'Compare ' }, { text: '/Users/me/ios/ContentView.swift Features/Home.swift', fg: ACCENT }] },
        'Diff `/Users/me/api/Schema.graphql Queries/User.graphql`',
        'Check "/Users/me/ios/ContentView.swift Features/Home.swift"',
      ],
      cols,
    );
    expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual([
      '/Users/me/ios/ContentView.swift',
      'Features/Home.swift',
    ]);
    expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual([
      '/Users/me/api/Schema.graphql',
      'Queries/User.graphql',
    ]);
    expect(detectFileLinks(buf, 3, cols).map((l) => l.text)).toEqual([
      '/Users/me/ios/ContentView.swift',
      'Features/Home.swift',
    ]);

    // Soft-wrapped (isWrapped: true) inline-styled .swift paths
    const bufWrap = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: '/Users/me/ios/ContentView.swift', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: 'Features/Home.swift', fg: ACCENT }], isWrapped: true },
      ],
      36,
    );
    expect(detectFileLinks(bufWrap, 1, 36).map((l) => l.text)).toEqual(['/Users/me/ios/ContentView.swift']);
    expect(detectFileLinks(bufWrap, 2, 36).map((l) => l.text)).toEqual(['Features/Home.swift']);
  });

  it('keeps exact symmetry when an inline span opens below a soft-wrapped indented/bulleted row (Round 5 #2)', () => {
    const cols = 45;
    const buf = makeBuffer(
      [
        { spans: [{ text: '- Saved the captured screenshot file right he' }], isWrapped: false },
        { spans: [{ text: 'at ' }, { text: '/Users/dprusak/Library/Mobile', fg: ACCENT }], isWrapped: true },
        { spans: [{ text: 'Documents/iCloud', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: 'Drive/projects/app/notes.md', fg: ACCENT }], isWrapped: false },
      ],
      cols,
    );
    const expected = '/Users/dprusak/Library/Mobile Documents/iCloud Drive/projects/app/notes.md';
    for (const lineNum of [2, 3, 4]) {
      expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
    }
  });

  it('keeps exact symmetry across two consecutive spilledLeadingSpace rows (Round 5 #3)', () => {
    const cols = 45;
    const buf = makeBuffer(
      [
        { spans: [{ text: '  Path: ' }, { text: '/Users/me/dir12/very-long/Application', fg: ACCENT }] },
        { spans: [{ text: '   ' }, { text: 'Support/com.aiterm.app/1234567/Application', fg: ACCENT }] },
        { spans: [{ text: '   ' }, { text: 'Support/iCloud', fg: ACCENT }] },
        { spans: [{ text: '  ' }, { text: 'Drive/screenshot.png', fg: ACCENT }] },
      ],
      cols,
    );
    const expected =
      '/Users/me/dir12/very-long/Application Support/com.aiterm.app/1234567/Application Support/iCloud Drive/screenshot.png';
    for (const lineNum of [1, 2, 3, 4]) {
      expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
    }
  });

  it('does NOT concatenate exact-cols lines ending in file.ext:line with the next line (Round 5 Pre-existing)', () => {
    const l1 = 'src/lib/components/terminal/api/foo.ts:10';
    const l2 = 'src/lib/components/terminal/api/bar.ts:20';
    const bufA = makeBuffer([l1, l2], l1.length);
    expect(detectFileLinks(bufA, 1, l1.length).map((l) => l.text)).toEqual(['src/lib/components/terminal/api/foo.ts']);
    expect(detectFileLinks(bufA, 2, l1.length).map((l) => l.text)).toEqual(['src/lib/components/terminal/api/bar.ts']);

    const g1 = 'src/lib/components/terminal/api/schema.graphql:10';
    const g2 = 'src/lib/components/terminal/api/models.graphql:20';
    const bufB = makeBuffer([g1, g2], g1.length);
    expect(detectFileLinks(bufB, 1, g1.length).map((l) => l.text)).toEqual(['src/lib/components/terminal/api/schema.graphql']);
    expect(detectFileLinks(bufB, 2, g1.length).map((l) => l.text)).toEqual(['src/lib/components/terminal/api/models.graphql']);

    // Non-allowlisted outside COMMON_PROJECT_DIRS (`api/`, `Features/`) and unstyled `Makefile:10`
    const a1 = 'api/schema.graphql:10';
    const a2 = 'api/models.graphql:20';
    const bufC = makeBuffer([a1, a2], a1.length);
    expect(detectFileLinks(bufC, 1, a1.length).map((l) => l.text)).toEqual(['api/schema.graphql']);
    expect(detectFileLinks(bufC, 2, a1.length).map((l) => l.text)).toEqual(['api/models.graphql']);

    const m1 = 'src/lib/components/terminal/Makefile:10';
    const m2 = 'src/lib/components/terminal/bar.ts:20';
    const bufD = makeBuffer([m1, m2], m1.length);
    expect(detectFileLinks(bufD, 1, m1.length).map((l) => l.text)).toEqual(['src/lib/components/terminal/Makefile']);
    expect(detectFileLinks(bufD, 2, m1.length).map((l) => l.text)).toEqual(['src/lib/components/terminal/bar.ts']);
  });

  // --- Regression tests for Round 6 code review findings ---

  it('keeps separate above/below budgets in long soft-wrapped blocks and wide terminals (Round 6 #1)', () => {
    // 12 soft-wrapped rows (cols = 50) with a 2-line path across rows 10 and 11
    const colsA = 50;
    const fillerA = 'x'.repeat(colsA);
    const row10 = `${'x'.repeat(30)} /app/src/components`;
    const row11 = '/Button.svelte end';
    const bufA = makeBuffer(
      [
        { spans: [{ text: fillerA }], isWrapped: false },
        ...Array.from({ length: 9 }, () => ({ spans: [{ text: fillerA }], isWrapped: true })),
        { spans: [{ text: row10 }], isWrapped: true },
        { spans: [{ text: row11 }], isWrapped: true },
      ],
      colsA,
    );
    for (const lineNum of [11, 12]) {
      expect(detectFileLinks(bufA, lineNum, colsA).map((l) => l.text)).toEqual([
        '/app/src/components/Button.svelte',
      ]);
    }

    // Wide terminal (cols = 220): 11 soft-wrapped rows exceeding 2048 chars, path across rows 9 & 10
    const colsB = 220;
    const fillerB = 'y'.repeat(colsB);
    const wideRow9 = `${'y'.repeat(200)} /app/src/components`;
    const wideRow10 = '/Button.svelte done';
    const bufB = makeBuffer(
      [
        { spans: [{ text: fillerB }], isWrapped: false },
        ...Array.from({ length: 8 }, () => ({ spans: [{ text: fillerB }], isWrapped: true })),
        { spans: [{ text: wideRow9 }], isWrapped: true },
        { spans: [{ text: wideRow10 }], isWrapped: true },
      ],
      colsB,
    );
    for (const lineNum of [10, 11]) {
      expect(detectFileLinks(bufB, lineNum, colsB).map((l) => l.text)).toEqual([
        '/app/src/components/Button.svelte',
      ]);
    }
  });

  it('resets blockMargin to 0 on isWrapped rows even with spilled leading spaces or list prefixes (Round 6 #2)', () => {
    const cols = 45;
    // Spilled leading space on soft-wrapped row
    const bufA = makeBuffer(
      [
        { spans: [{ text: 'Saved the captured screenshot file right here' }], isWrapped: false },
        { spans: [{ text: ' at ' }, { text: '/Users/dprusak/Library/Mobile', fg: ACCENT }], isWrapped: true },
        { spans: [{ text: 'Documents/iCloud/notes.md', fg: ACCENT }], isWrapped: false },
      ],
      cols,
    );
    for (const lineNum of [2, 3]) {
      expect(detectFileLinks(bufA, lineNum, cols).map((l) => l.text)).toEqual([
        '/Users/dprusak/Library/Mobile Documents/iCloud/notes.md',
      ]);
    }

    // List-like `- ` at col 0 of a soft-wrapped row
    const bufB = makeBuffer(
      [
        { spans: [{ text: '- Saved the captured screenshot file right he' }], isWrapped: false },
        { spans: [{ text: '- ' }, { text: '/Users/dprusak/Library/Mobile', fg: ACCENT }], isWrapped: true },
        { spans: [{ text: 'Documents/iCloud/notes.md', fg: ACCENT }], isWrapped: false },
      ],
      cols,
    );
    for (const lineNum of [2, 3]) {
      expect(detectFileLinks(bufB, lineNum, cols).map((l) => l.text)).toEqual([
        '/Users/dprusak/Library/Mobile Documents/iCloud/notes.md',
      ]);
    }
  });

  // --- Regression tests for Round 7 code review findings ---

  it('stitches exact-cols wraps of filenames/dirs starting with extensionless KNOWN_FILENAMES while guarding separate paths (Round 7 #1)', () => {
    // Unstyled exact-cols wraps
    const cases: Array<[string, string, string]> = [
      ['Check this file: src/lib/utils/configure', 'Store.ts for details', 'src/lib/utils/configureStore.ts'],
      ['Check this guide: docs/references/README', '_DEV.md for details', 'docs/references/README_DEV.md'],
      ['Build using this file: deploy/Dockerfile', '-prod in CI', 'deploy/Dockerfile-prod'],
      ['Check this file: src/hooks/configure', 'Auth/index.ts for details', 'src/hooks/configureAuth/index.ts'],
    ];
    for (const [line1, line2, expected] of cases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    // Inline-styled exact-cols wraps
    const styledCases: Array<[string, string, string, string, string]> = [
      ['Check this file: ', 'src/lib/utils/configure', 'Store.ts', ' for details', 'src/lib/utils/configureStore.ts'],
      ['Build using this file: ', 'deploy/Dockerfile', '-prod', ' in CI', 'deploy/Dockerfile-prod'],
    ];
    for (const [prefix, p1, p2, suffix, expected] of styledCases) {
      const cols = prefix.length + p1.length;
      const buf = makeBuffer(
        [
          { spans: [{ text: prefix }, { text: p1, fg: ACCENT }] },
          { spans: [{ text: p2, fg: ACCENT }, { text: suffix }] },
        ],
        cols,
      );
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    // Separate paths / trailing prose after exact-cols extensionless known filename stay separate
    const mk = 'build/project/subdir/Makefile';
    const bufProject = makeBuffer([mk, 'src/lib/app.ts'], mk.length);
    expect(detectFileLinks(bufProject, 1, mk.length).map((l) => l.text)).toEqual([mk]);
    expect(detectFileLinks(bufProject, 2, mk.length).map((l) => l.text)).toEqual(['src/lib/app.ts']);

    const bufWord = makeBuffer([mk, 'done.'], mk.length);
    expect(detectFileLinks(bufWord, 1, mk.length).map((l) => l.text)).toEqual([mk]);
    expect(detectFileLinks(bufWord, 2, mk.length)).toEqual([]);

    const mkLine = 'build/project/subdir/Makefile:10';
    const bufLineSuffix = makeBuffer([mkLine, '-prod'], mkLine.length);
    expect(detectFileLinks(bufLineSuffix, 1, mkLine.length).map((l) => l.text)).toEqual([mk]);
  });

  it('recognizes inline-styled spans starting at col 0 or after a spilled default space on isWrapped rows (Round 7 Pre-existing)', () => {
    const cols = 45;
    const expected = '/Users/dprusak/my files/shared folder/notes.md';

    // Spilled default space at col 0 of isWrapped row followed by ACCENT path
    const bufA = makeBuffer(
      [
        { spans: [{ text: 'Saved the captured screenshot file right here' }], isWrapped: false },
        { spans: [{ text: ' ' }, { text: '/Users/dprusak/my files/shared', fg: ACCENT }], isWrapped: true },
        { spans: [{ text: 'folder/notes.md', fg: ACCENT }], isWrapped: false },
      ],
      cols,
    );
    for (const lineNum of [2, 3]) {
      const links = detectFileLinks(bufA, lineNum, cols);
      expect(links.map((l) => l.text)).toEqual([expected]);
      expect(links[0].range).toEqual({
        start: { x: 2, y: 2 },
        end: { x: 15, y: 3 },
      });
    }

    // Trailing space on default row 0, ACCENT path starts at col 0 of isWrapped row 1
    const bufB = makeBuffer(
      [
        { spans: [{ text: 'Saved the captured screenshot file right her ' }], isWrapped: false },
        { spans: [{ text: '/Users/dprusak/my files/shared', fg: ACCENT }], isWrapped: true },
        { spans: [{ text: 'folder/notes.md', fg: ACCENT }], isWrapped: false },
      ],
      cols,
    );
    for (const lineNum of [2, 3]) {
      const links = detectFileLinks(bufB, lineNum, cols);
      expect(links.map((l) => l.text)).toEqual([expected]);
      expect(links[0].range).toEqual({
        start: { x: 1, y: 2 },
        end: { x: 15, y: 3 },
      });
    }

    // Whole-line colored soft-wrapped log stays wholeLineStyled and does NOT merge via Pass 1
    const bufRed = makeBuffer(
      [
        { spans: [{ text: 'ERROR: failed opening /Users/me/dir/first.ts ', fg: RED }], isWrapped: false },
        { spans: [{ text: 'and /Users/me/dir/second.ts today', fg: RED }], isWrapped: true },
      ],
      cols,
    );
    expect(detectFileLinks(bufRed, 1, cols).map((l) => l.text)).toEqual(['/Users/me/dir/first.ts']);
    expect(detectFileLinks(bufRed, 2, cols).map((l) => l.text)).toEqual(['/Users/me/dir/second.ts']);

    // Whole-line RED soft-wrapped non-path + spaced path still falls through to Pass 3 (no Pass 1)
    const bufRedSpaced = makeBuffer(
      [
        { spans: [{ text: 'Saved the captured screenshot file right her ', fg: RED }], isWrapped: false },
        { spans: [{ text: '/Users/dprusak/my files/shared', fg: RED }], isWrapped: true },
        { spans: [{ text: 'folder/notes.md', fg: RED }], isWrapped: false },
      ],
      cols,
    );
    expect(detectFileLinks(bufRedSpaced, 2, cols).map((l) => l.text)).toEqual([
      '/Users/dprusak/my',
      'files/shared',
    ]);
    expect(detectFileLinks(bufRedSpaced, 3, cols).map((l) => l.text)).toEqual(['folder/notes.md']);
  });

  // --- Regression tests for Round 8 code review findings ---

  it('guards inline-styled extensionless KNOWN_FILENAMES, sentence-ending dots, and delimited next-line paths (Round 8 #1-#3)', () => {
    // Inline-styled extensionless KNOWN_FILENAMES followed by prose
    const buf1 = makeBuffer(
      [
        { spans: [{ text: 'Updated ' }, { text: 'build/project/subdir/Makefile', fg: ACCENT }] },
        { spans: [{ text: 'done.', fg: ACCENT }] },
      ],
      37,
    );
    expect(detectFileLinks(buf1, 1, 37).map((l) => l.text)).toEqual(['build/project/subdir/Makefile']);
    expect(detectFileLinks(buf1, 2, 37)).toEqual([]);

    const buf2 = makeBuffer(
      [
        { spans: [{ text: 'Updated ' }, { text: 'build/project/subdir/Makefile', fg: ACCENT }] },
        { spans: [{ text: 'make build', fg: ACCENT }, { text: ' succeeded.' }] },
      ],
      37,
    );
    expect(detectFileLinks(buf2, 1, 37).map((l) => l.text)).toEqual(['build/project/subdir/Makefile']);

    const buf3 = makeBuffer(
      [
        { spans: [{ text: 'You should read the project ' }, { text: 'README', fg: ACCENT }] },
        { spans: [{ text: 'today', fg: ACCENT }, { text: ' before deploying' }] },
      ],
      34,
    );
    expect(detectFileLinks(buf3, 1, 34).map((l) => l.text)).toEqual(['README']);

    // Narrow space-free inline span (>= 40 cols, < terminal cols) ending in Makefile + prose
    const buf4 = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: 'deeply/nested/project/component/subdir/Makefile', fg: ACCENT }] },
        { spans: [{ text: 'done', fg: ACCENT }, { text: ' ok' }] },
      ],
      80,
    );
    expect(detectFileLinks(buf4, 1, 80).map((l) => l.text)).toEqual([
      'deeply/nested/project/component/subdir/Makefile',
    ]);

    // Sentence-ending period on exact-cols extensionless KNOWN_FILENAMES must not glue prose
    const s1 = 'Check build/project/subdir/Makefile.';
    const bufDot1 = makeBuffer([s1, 'Next sentence here.'], s1.length);
    expect(detectFileLinks(bufDot1, 1, s1.length).map((l) => l.text)).toEqual(['build/project/subdir/Makefile']);
    expect(detectFileLinks(bufDot1, 2, s1.length)).toEqual([]);

    const s2 = 'build/project/subdir/Makefile.';
    const bufDot2 = makeBuffer([s2, 'done.'], s2.length);
    expect(detectFileLinks(bufDot2, 1, s2.length).map((l) => l.text)).toEqual(['build/project/subdir/Makefile']);
    expect(detectFileLinks(bufDot2, 2, s2.length)).toEqual([]);

    // Genuine wrap right after dot before known extension still stitches (`README.` + `md`)
    const rDot = 'Check docs/references/guide/README.';
    const bufDot3 = makeBuffer([rDot, 'md for details'], rDot.length);
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufDot3, lineNum, rDot.length).map((l) => l.text)).toEqual([
        'docs/references/guide/README.md',
      ]);
    }

    // Parenthesized/bracketed paths after exact-cols KNOWN_FILENAMES or plausible extensions stay separate
    const mk = 'build/project/subdir/Makefile';
    const bufParenUnstyled = makeBuffer([mk, '(src/lib/app.ts)'], mk.length);
    expect(detectFileLinks(bufParenUnstyled, 1, mk.length).map((l) => l.text)).toEqual([mk]);
    expect(detectFileLinks(bufParenUnstyled, 2, mk.length).map((l) => l.text)).toEqual(['src/lib/app.ts']);

    const bufParenStyled = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: mk, fg: ACCENT }] },
        { spans: [{ text: '(src/lib/app.ts)', fg: ACCENT }] },
      ],
      4 + mk.length,
    );
    expect(detectFileLinks(bufParenStyled, 1, 4 + mk.length).map((l) => l.text)).toEqual([mk]);
    expect(detectFileLinks(bufParenStyled, 2, 4 + mk.length).map((l) => l.text)).toEqual(['src/lib/app.ts']);

    const gql = 'api/v1/graphql/schema.graphql';
    const bufGqlParen = makeBuffer([gql, '(src/lib/app.ts)'], gql.length);
    expect(detectFileLinks(bufGqlParen, 1, gql.length).map((l) => l.text)).toEqual([gql]);
    expect(detectFileLinks(bufGqlParen, 2, gql.length).map((l) => l.text)).toEqual(['src/lib/app.ts']);
  });

  it('propagates soft-wrapped style transitions backward across logical lines and preserves trailing space styles (Round 8 #4-#5)', () => {
    // Leading uniformly-styled row transitioning to default on isWrapped continuation
    const path1 = '/Users/dprusak/my files/shared folder/notes.md';
    const bufLead = makeBuffer(
      [
        { spans: [{ text: path1, fg: ACCENT }], isWrapped: false },
        { spans: [{ text: ' was saved successfully' }], isWrapped: true },
      ],
      path1.length,
    );
    expect(detectFileLinks(bufLead, 1, path1.length).map((l) => l.text)).toEqual([path1]);

    // Two inline-styled spaced paths split across an isWrapped row with leading default space
    const aPath = '/Users/dprusak/my files/a.md';
    const bPath = '/Users/dprusak/my files/b.md';
    const bufTwo = makeBuffer(
      [
        { spans: [{ text: aPath, fg: ACCENT }], isWrapped: false },
        { spans: [{ text: ' ' }, { text: bPath, fg: ACCENT }], isWrapped: true },
      ],
      aPath.length,
    );
    expect(detectFileLinks(bufTwo, 1, aPath.length).map((l) => l.text)).toEqual([aPath]);
    expect(detectFileLinks(bufTwo, 2, aPath.length).map((l) => l.text)).toEqual([bPath]);

    // Trailing default space at cols - 1 closes ACCENT run cleanly before isWrapped default text
    const bufTrail1 = makeBuffer(
      [
        {
          spans: [
            { text: 'Check this path: ' },
            { text: '/Users/me/my files/notes.md', fg: ACCENT },
            { text: ' ' },
          ],
          isWrapped: false,
        },
        { spans: [{ text: 'for details' }], isWrapped: true },
      ],
      45,
    );
    expect(detectFileLinks(bufTrail1, 1, 45).map((l) => l.text)).toEqual(['/Users/me/my files/notes.md']);

    // Trailing default space at cols - 1 separates two ACCENT spaced paths across isWrapped boundary
    const first = '/Users/me/my files/first.md';
    const second = '/Users/me/my files/second.md';
    const bufTrail2 = makeBuffer(
      [
        { spans: [{ text: first, fg: ACCENT }, { text: ' ' }], isWrapped: false },
        { spans: [{ text: second, fg: ACCENT }], isWrapped: true },
      ],
      first.length + 1,
    );
    expect(detectFileLinks(bufTrail2, 1, first.length + 1).map((l) => l.text)).toEqual([first]);
    expect(detectFileLinks(bufTrail2, 2, first.length + 1).map((l) => l.text)).toEqual([second]);
  });

  // --- Regression tests for Round 9 code review findings ---

  it('excludes wide-char wrap spacers at cols - 1 from trailing style transitions and preserves middle/interior space transitions (Round 9 #1, Nit, Pre-existing)', () => {
    // Whole-line RED soft-wrapped log ending with RED space + DEFAULT wide-char wrap spacer at cols - 1
    const bufRedWide = makeBuffer(
      [
        { spans: [{ text: '/Users/me/dir/foo error.log ', fg: RED }], isWrapped: false },
        { spans: [{ text: '中文详情', fg: RED }], isWrapped: true },
      ],
      29,
    );
    expect(detectFileLinks(bufRedWide, 1, 29).map((l) => l.text)).toEqual([
      '/Users/me/dir/foo',
      'error.log',
    ]);

    // Inline-styled spaced path with 1 real space before wide-char wrap spacer at cols - 1
    const bufWideSpaced = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: '/Users/me/my files/dir ', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: '中文/notes.md', fg: ACCENT }], isWrapped: true },
      ],
      28,
    );
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufWideSpaced, lineNum, 28).map((l) => l.text)).toEqual([
        '/Users/me/my files/dir 中文/notes.md',
      ]);
    }

    // Middle differing trailing-space style ([ACCENT, DEFAULT, ACCENT]) preserves both spaced paths
    const bufMidTrail = makeBuffer(
      [
        {
          spans: [
            { text: '/Users/me/my files/a.md', fg: ACCENT },
            { text: ' ', fg: ACCENT },
            { text: ' ' },
            { text: ' ', fg: ACCENT },
          ],
          isWrapped: false,
        },
        { spans: [{ text: '/Users/me/my files/b.md', fg: ACCENT }], isWrapped: true },
      ],
      26,
    );
    expect(detectFileLinks(bufMidTrail, 1, 26).map((l) => l.text)).toEqual(['/Users/me/my files/a.md']);
    expect(detectFileLinks(bufMidTrail, 2, 26).map((l) => l.text)).toEqual(['/Users/me/my files/b.md']);

    // Interior default-styled space separating two ACCENT spaced paths on the same row
    const bufInterior = makeBuffer(
      [
        {
          spans: [
            { text: '/Users/me/my files/first.md', fg: ACCENT },
            { text: ' ' },
            { text: '/Users/me/my files/second.md', fg: ACCENT },
          ],
          isWrapped: false,
        },
      ],
      80,
    );
    expect(detectFileLinks(bufInterior, 1, 80).map((l) => l.text)).toEqual([
      '/Users/me/my files/first.md',
      '/Users/me/my files/second.md',
    ]);
  });

  it('guards trailing sentence-ending dots across all completed-tail families (Round 9 #2)', () => {
    // KNOWN_FILENAMES + `.` followed by capitalized word whose lowercase is in FILE_EXTENSIONS (`Go`)
    const mkDot = 'Check build/project/subdir/Makefile.';
    const bufMkGo = makeBuffer([mkDot, 'Go to the next step.'], mkDot.length);
    expect(detectFileLinks(bufMkGo, 1, mkDot.length).map((l) => l.text)).toEqual([
      'build/project/subdir/Makefile',
    ]);
    expect(detectFileLinks(bufMkGo, 2, mkDot.length)).toEqual([]);

    // Inline-styled `(Makefile).` + `Go next`
    const bufParenDot = makeBuffer(
      [
        { spans: [{ text: 'Check ' }, { text: '(build/project/subdir/Makefile).', fg: ACCENT }] },
        { spans: [{ text: 'Go next', fg: ACCENT }] },
      ],
      38,
    );
    expect(detectFileLinks(bufParenDot, 1, 38).map((l) => l.text)).toEqual([
      'build/project/subdir/Makefile',
    ]);
    expect(detectFileLinks(bufParenDot, 2, 38)).toEqual([]);

    // Known extension + `.` followed by `Go` or `.env`
    const tsDot = 'Check src/app.ts.';
    const bufTsGo = makeBuffer([tsDot, 'Go to the next step.'], tsDot.length);
    expect(detectFileLinks(bufTsGo, 1, tsDot.length).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(bufTsGo, 2, tsDot.length)).toEqual([]);

    const bufTsEnv = makeBuffer([tsDot, '.env is loaded'], tsDot.length);
    expect(detectFileLinks(bufTsEnv, 1, tsDot.length).map((l) => l.text)).toEqual(['src/app.ts']);
    expect(detectFileLinks(bufTsEnv, 2, tsDot.length).map((l) => l.text)).toEqual(['.env']);

    // Non-allowlisted plausible extension + `.` followed by sentence prose (unstyled & inline-styled)
    const gqlDot = 'Check api/v1/graphql/schema.graphql.';
    const bufGql = makeBuffer([gqlDot, 'Next sentence here.'], gqlDot.length);
    expect(detectFileLinks(bufGql, 1, gqlDot.length).map((l) => l.text)).toEqual([
      'api/v1/graphql/schema.graphql',
    ]);
    expect(detectFileLinks(bufGql, 2, gqlDot.length)).toEqual([]);

    const bufGqlStyled = makeBuffer(
      [
        { spans: [{ text: 'Check ' }, { text: 'api/v1/graphql/schema.graphql.', fg: ACCENT }] },
        { spans: [{ text: 'Next sentence here.', fg: ACCENT }] },
      ],
      gqlDot.length,
    );
    expect(detectFileLinks(bufGqlStyled, 1, gqlDot.length).map((l) => l.text)).toEqual([
      'api/v1/graphql/schema.graphql',
    ]);
    expect(detectFileLinks(bufGqlStyled, 2, gqlDot.length)).toEqual([]);

    // Genuine wrap right after dot before lowercase known extension still stitches (`vite.config.` + `ts`)
    const cfgDot = 'Check src/lib/vite.config.';
    const bufCfg = makeBuffer([cfgDot, 'ts for details'], cfgDot.length);
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufCfg, lineNum, cfgDot.length).map((l) => l.text)).toEqual([
        'src/lib/vite.config.ts',
      ]);
    }
  });

  // --- Regression tests for Round 10 code review findings ---

  it('distinguishes written trailing spaces at cols - 1 from empty wide-char wrap spacers (Round 10 #1)', () => {
    // 2 real written spaces at cols 26..27 before wide char must stay multi-space (not merged)
    const bufTwoSpaces = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: '/Users/me/my files/dir  ', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: '中文/notes.md', fg: ACCENT }], isWrapped: true },
      ],
      28,
    );
    expect(detectFileLinks(bufTwoSpaces, 1, 28).map((l) => l.text)).toEqual([
      '/Users/me/my',
      'files/dir',
    ]);
    expect(detectFileLinks(bufTwoSpaces, 2, 28).map((l) => l.text)).toEqual(['中文/notes.md']);

    // Default written space at cols - 1 before wide char still marks a style transition
    const bufStyleAtEnd = makeBuffer(
      [
        { spans: [{ text: '/Users/me/my files/a.md ', fg: ACCENT }, { text: ' ' }], isWrapped: false },
        { spans: [{ text: '中文/b.md', fg: ACCENT }], isWrapped: true },
      ],
      25,
    );
    expect(detectFileLinks(bufStyleAtEnd, 1, 25).map((l) => l.text)).toEqual(['/Users/me/my files/a.md']);
    expect(detectFileLinks(bufStyleAtEnd, 2, 25).map((l) => l.text)).toEqual(['中文/b.md']);

    // 1 real written space at cols - 1 before wide char preserves the space (not concat)
    const bufOneSpace = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: '/Users/me/my files/dir ', fg: ACCENT }], isWrapped: false },
        { spans: [{ text: '中文/notes.md', fg: ACCENT }], isWrapped: true },
      ],
      27,
    );
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufOneSpace, lineNum, 27).map((l) => l.text)).toEqual([
        '/Users/me/my files/dir 中文/notes.md',
      ]);
    }
  });

  it('stitches wrapped dotted directories and multi-dot filenames while guarding dotfiles/extensionless sentence dots (Round 10 #2 & Pre-existing)', () => {
    const stitchCases: Array<[string, string, string]> = [
      ['See /Users/me/Library/Logs/com.aiterm.', 'dev/aiterm-dev.log', '/Users/me/Library/Logs/com.aiterm.dev/aiterm-dev.log'],
      ['See /Users/me/Library/Caches/com.apple.', 'Safari/cache.json', '/Users/me/Library/Caches/com.apple.Safari/cache.json'],
      ['See /Users/me/Library/Logs/com.aiterm.', 'app/accounts/shot.png', '/Users/me/Library/Logs/com.aiterm.app/accounts/shot.png'],
      ['Check src/config/vite.config.', 'local.ts for details', 'src/config/vite.config.local.ts'],
      ['Check src/styles/Button.module.', 'css.d.ts', 'src/styles/Button.module.css.d.ts'],
      ['Check api/v1/graphql/schema.v2.', 'graphql for details', 'api/v1/graphql/schema.v2.graphql'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    // Inline-styled dotted directory wrap
    const p1 = '/Users/me/Library/Logs/com.aiterm.';
    const p2 = 'dev/aiterm-dev.log';
    const bufStyledDotDir = makeBuffer(
      [
        { spans: [{ text: 'See ' }, { text: p1, fg: ACCENT }] },
        { spans: [{ text: p2, fg: ACCENT }] },
      ],
      4 + p1.length,
    );
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufStyledDotDir, lineNum, 4 + p1.length).map((l) => l.text)).toEqual([
        p1 + p2,
      ]);
    }

    // Sentence-ending dot on dotfile and extensionless path must not glue prose
    const gi = 'Check /Users/me/project/.gitignore.';
    const bufGi = makeBuffer([gi, 'Next sentence here.'], gi.length);
    expect(detectFileLinks(bufGi, 1, gi.length).map((l) => l.text)).toEqual(['/Users/me/project/.gitignore']);
    expect(detectFileLinks(bufGi, 2, gi.length)).toEqual([]);

    const bufGiStyled = makeBuffer(
      [
        { spans: [{ text: 'Check ' }, { text: '/Users/me/project/.gitignore.', fg: ACCENT }] },
        { spans: [{ text: 'Next sentence here.', fg: ACCENT }] },
      ],
      gi.length,
    );
    expect(detectFileLinks(bufGiStyled, 1, gi.length).map((l) => l.text)).toEqual(['/Users/me/project/.gitignore']);
    expect(detectFileLinks(bufGiStyled, 2, gi.length)).toEqual([]);

    const extless = 'Check /Users/me/project/src/utils.';
    const bufExtless = makeBuffer([extless, 'Next sentence here.'], extless.length);
    expect(detectFileLinks(bufExtless, 1, extless.length).map((l) => l.text)).toEqual(['/Users/me/project/src/utils']);
    expect(detectFileLinks(bufExtless, 2, extless.length)).toEqual([]);
  });

  // --- Regression tests for Round 11 code review findings ---

  it('guards trailing dots on terminal/non-allowlisted files and URLs while preserving parent-dir .. wraps (Round 11 #1-#2 & Nit)', () => {
    // Dotfiles & extensionless KNOWN_FILENAMES + `.` must not glue bare filenames or relative paths
    const sepCases: Array<[string, string, string[], string[]]> = [
      ['Check /Users/me/project/Makefile.', 'package.json was also updated.', ['/Users/me/project/Makefile'], ['package.json']],
      ['Check /Users/me/project/.gitignore.', 'package.json was also updated.', ['/Users/me/project/.gitignore'], ['package.json']],
      ['Check /Users/me/project/.gitignore.', 'app/routes/page.tsx was updated.', ['/Users/me/project/.gitignore'], ['app/routes/page.tsx']],
      ['Check /Users/me/project/Makefile.', 'client/App.tsx was updated.', ['/Users/me/project/Makefile'], ['client/App.tsx']],
      ['Updated api/schema.graphql.', 'https://example.com/docs has info.', ['api/schema.graphql'], []],
      ['Check /Users/me/project/src/utils.', 'https://example.com/docs has info.', ['/Users/me/project/src/utils'], []],
      ['Updated api/schema.graphql.', 'app/routes/page.tsx was updated.', ['api/schema.graphql'], ['app/routes/page.tsx']],
      ['Updated api/schema.graphql.', 'client/App.tsx was updated.', ['api/schema.graphql'], ['client/App.tsx']],
      ['Updated api/schema.graphql.', 'macOS/Linux builds pass.', ['api/schema.graphql'], ['macOS/Linux']],
      ['Visit https://example.com/app.php.', 'client/App.tsx calls this route.', [], ['client/App.tsx']],
      ['Updated api/schema.graphql.', 'package.json was also updated.', ['api/schema.graphql'], ['package.json']],
      ['Check Sources/App/Model.swift.', 'git diff shows the changes.', ['Sources/App/Model.swift'], []],
      ['Check /Users/me/project/src/utils.', 'package.json was also updated.', ['/Users/me/project/src/utils'], ['package.json']],
      ['See /Users/me/Library/Logs/com.aiterm.', 'package.json was also updated.', ['/Users/me/Library/Logs/com.aiterm'], ['package.json']],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }

    // Parent-directory `..` wraps right before `/` still stitch
    const pd1 = 'See ../..';
    const bufPd1 = makeBuffer([pd1, '/src/app.ts'], pd1.length);
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufPd1, lineNum, pd1.length).map((l) => l.text)).toEqual(['../../src/app.ts']);
    }

    const pd2 = 'See /Users/me/proj/..';
    const bufPd2 = makeBuffer([pd2, '/other/file.ts'], pd2.length);
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufPd2, lineNum, pd2.length).map((l) => l.text)).toEqual([
        '/Users/me/proj/../other/file.ts',
      ]);
    }
  });

  // --- Regression tests for Round 12 code review findings ---

  it('prevents false reverse-DNS/URL/comment/command glues while stitching numeric versions, reverse-DNS filenames, and dot-dir wraps (Round 12 #1-#4 & Pre-existing)', () => {
    // Must stay separate
    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1: Non-allowlisted files whose stem matches TLD words (`App.swift`, `app.php`, `Net.cs`)
      ['Check Sources/App/App.swift.', 'client/App.tsx was updated.', ['Sources/App/App.swift'], ['client/App.tsx']],
      ['Check Sources/App/App.swift.', 'macOS/Linux builds pass.', ['Sources/App/App.swift'], ['macOS/Linux']],
      ['Updated backend/app.php.', 'app/routes/page.tsx was updated.', ['backend/app.php'], ['app/routes/page.tsx']],
      // #2: Wrapped/prefixed URLs (`<https://...>`, `url:https://...`, `url=https://...`)
      ['See /Users/me/Library/Logs/com.aiterm.', '<https://example.com/docs> for info.', ['/Users/me/Library/Logs/com.aiterm'], []],
      ['See /Users/me/Library/Logs/com.aiterm.', 'url:https://example.com/docs', ['/Users/me/Library/Logs/com.aiterm'], []],
      ['Visit <https://example.com/app.php.', 'client/App.tsx calls this route.', [], ['client/App.tsx']],
      ['Visit url=https://example.com/app.php.', 'client/App.tsx calls this route.', [], ['client/App.tsx']],
      // #3: `..` followed by `//` comments or protocol-relative URLs (trailing dots stripped by Pass 3)
      ['See /Users/me/proj/..', '// comment here', ['/Users/me/proj/'], []],
      ['See ../..', '//example.com/foo.ts', ['../'], []],
      // Pre-existing #1: Completed files ending in `.` followed by lowercase command words in FILE_EXTENSIONS
      ['Check src/app.ts.', 'go test ./...', ['src/app.ts'], ['./']],
      ['Updated api/schema.graphql.', 'log output shows errors.', ['api/schema.graphql'], []],
      ['Check /Users/me/project/.gitignore.', 'bash scripts/run.sh', ['/Users/me/project/.gitignore'], ['scripts/run.sh']],
      ['Check /Users/me/project/Makefile.', 'go build', ['/Users/me/project/Makefile'], []],
      // Pre-existing #2: Extensionless paths or `.app` paths ending in `.` followed by `app/...`
      ['Check /Users/me/project/src/utils.', 'app/routes/page.tsx was updated.', ['/Users/me/project/src/utils'], ['app/routes/page.tsx']],
      ['Check /Users/me/project/MyApp.app.', 'app/routes/page.tsx was updated.', ['/Users/me/project/MyApp.app'], ['app/routes/page.tsx']],
      // Multi-dot prefix followed by standalone filename `package.json`
      ['Check src/config/vite.config.', 'package.json was also updated.', ['src/config/vite.config'], ['package.json']],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }

    // Must stitch cleanly
    const stitchCases: Array<[string, string, string]> = [
      // #3: Unstyled `..` + `/...`
      ['Compare with ..', '/src/app.ts', '../src/app.ts'],
      // #4: Numeric version wraps, reverse-DNS filenames, single-dot `/./` wraps
      ['See /Users/me/.nvm/versions/node/v20.18.', '1/bin/node', '/Users/me/.nvm/versions/node/v20.18.1/bin/node'],
      ['See /usr/local/Cellar/openssl@3/3.3.', '2/lib/libssl.dylib', '/usr/local/Cellar/openssl@3/3.3.2/lib/libssl.dylib'],
      ['See releases/app-1.2.', '3.json', 'releases/app-1.2.3.json'],
      ['See /Users/me/Library/Logs/com.aiterm.', 'dev.log', '/Users/me/Library/Logs/com.aiterm.dev.log'],
      ['See /Users/me/proj/.', '/other/file.ts', '/Users/me/proj/./other/file.ts'],
      // TitleCase macOS `.app` bundle wrap still stitches
      ['See /Users/me/Applications/MyApp.', 'app/Contents/MacOS/MyApp', '/Users/me/Applications/MyApp.app/Contents/MacOS/MyApp'],
      // Pre-existing #3: Multi-dot wraps after extensions that are also multi-dot qualifiers (`.svelte.`, `.css.`)
      ['Check src/stores/workspaces.svelte.', 'test.ts for details', 'src/stores/workspaces.svelte.test.ts'],
      ['Check src/styles/Button.module.css.', 'd.ts for details', 'src/styles/Button.module.css.d.ts'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }
  });

  // --- Regression tests for Round 13 code review findings ---

  it('guards trailing-slash URLs, C block comments, empty tailBase, and dir-suffix paths while stitching .svelte.ts, Gemfile.lock, .eslintrc.json, and com.aiterm.app.log (Round 13)', () => {
    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1: URL ending in `/.` before non-common root absolute path
      ['Visit https://example.com/.', '/srv/app.ts handles this.', [], ['/srv/app.ts']],
      ['Visit <https://example.com/.', '/srv/app.ts handles this.', [], ['/srv/app.ts']],
      // #3: `/.` and `/..` before C block comments / operators
      ['See /Users/me/proj/.', '/* block comment */', ['/Users/me/proj/'], []],
      ['See /Users/me/proj/..', '/* block comment */', ['/Users/me/proj/'], []],
      // Pre-existing #1: Empty tailBase (`Check /Users/me/project/.`) must not glue onto next line
      ['Check /Users/me/project/.', 'dev/server.ts was updated.', ['/Users/me/project/'], ['dev/server.ts']],
      ['Check /Users/me/project/.', 'config.json was updated.', ['/Users/me/project/'], ['config.json']],
      ['Check /Users/me/project/.', 'go build', ['/Users/me/project/'], []],
      // Pre-existing #2: Dir-suffix paths (`MyApp.app.`, `repo.git.`) must not glue in Branches 2-3
      ['Check /Users/me/project/MyApp.app.', 'config.json was also updated.', ['/Users/me/project/MyApp.app'], ['config.json']],
      ['Check /Users/me/project/MyApp.app.', 'go build', ['/Users/me/project/MyApp.app'], []],
      ['Check /Users/me/project/repo.git.', 'bash scripts/run.sh', ['/Users/me/project/repo.git'], ['scripts/run.sh']],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }

    const stitchCases: Array<[string, string, string]> = [
      // #2: `.svelte.ts`, `Gemfile.lock`, `.eslintrc.json`
      ['Check src/lib/stores/workspaces.svelte.', 'ts for details', 'src/lib/stores/workspaces.svelte.ts'],
      ['Check /Users/me/app/Gemfile.', 'lock was updated.', '/Users/me/app/Gemfile.lock'],
      ['Check /Users/me/app/.eslintrc.', 'json was updated.', '/Users/me/app/.eslintrc.json'],
      // Nit: `com.aiterm.` + `app.log`
      ['See /Users/me/Library/Logs/com.aiterm.', 'app.log', '/Users/me/Library/Logs/com.aiterm.app.log'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }
  });

  // --- Regression tests for Round 14 code review findings ---

  it('handles parent-dir wraps with :line/punctuation and guards extended dotfiles, completed reverse-DNS dirs, and non-ts/js .css/.svelte tails (Round 14)', () => {
    const stitchCases: Array<[string, string, string]> = [
      ['See /Users/me/proj/..', '/other/file.ts:42:5', '/Users/me/proj/../other/file.ts'],
      ['See /Users/me/proj/..', '/other/file.ts, then test.', '/Users/me/proj/../other/file.ts'],
      ['Error in /Users/me/proj/.', '/other/file.ts:', '/Users/me/proj/./other/file.ts'],
      ['Check `/Users/me/proj/..', '/other/file.ts`', '/Users/me/proj/../other/file.ts'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1 related: `/tmp.` after `/.` must stay separate
      ['Check /Users/me/proj/.', '/tmp. is writable', ['/Users/me/proj/'], ['/tmp']],
      // #2: Dotfile with plausible non-allowlisted extension (`.settings.plist.`) + `json`
      ['Check /Users/me/app/.settings.plist.', 'json is preferred.', ['/Users/me/app/.settings.plist'], []],
      // #3: Completed reverse-DNS bundle IDs + `app.ts`
      ['Check /Users/me/dir/com.aiterm.dev.', 'app.ts was updated.', ['/Users/me/dir/com.aiterm.dev'], ['app.ts']],
      ['Check /Users/me/dir/com.example.backend.', 'app.ts handles routing.', ['/Users/me/dir/com.example.backend'], ['app.ts']],
      // Nit: `.css.` + `html`, `.svelte.` + `css`
      ['Check src/styles.css.', 'html was updated.', ['src/styles.css'], []],
      ['Check src/App.svelte.', 'css is scoped.', ['src/App.svelte'], []],
      // Pre-existing: Completed reverse-DNS dir-suffix paths (`com.aiterm.app.`) + relative paths
      ['Check /Users/me/dir/com.aiterm.app.', 'app/routes/page.tsx was updated.', ['/Users/me/dir/com.aiterm.app'], ['app/routes/page.tsx']],
      ['Check /Users/me/dir/com.aiterm.app.', 'client/App.tsx was updated.', ['/Users/me/dir/com.aiterm.app'], ['client/App.tsx']],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }
  });

  // --- Regression tests for Round 15 code review findings ---

  it('guards reverse-DNS tails in Branches 2-3, strips punctuation in isCommonAbsoluteRoot, and scopes .css/.svelte multi-dot suffixes (Round 15)', () => {
    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1: Reverse-DNS tails must not glue onto code/config files via `|| isReverseDns` or `!tailHasPlausibleExt`
      ['Check /Users/me/dir/com.example.backend.', 'server.ts handles routing.', ['/Users/me/dir/com.example.backend'], ['server.ts']],
      ['Check /Users/me/dir/com.example.backend.', 'config.json was updated.', ['/Users/me/dir/com.example.backend'], ['config.json']],
      ['Check /Users/me/dir/com.example.application.', 'server.ts handles routing.', ['/Users/me/dir/com.example.application'], ['server.ts']],
      ['See /Users/me/Library/Logs/com.aiterm.', 'dev.ts was updated.', ['/Users/me/Library/Logs/com.aiterm'], ['dev.ts']],
      // #2: Reverse-DNS + `DIR_DOT_SUFFIXES ∩ MULTI_DOT_SEGMENTS` (`com.aiterm.dev.`) in Branches 2 & 3
      ['Check /Users/me/dir/com.aiterm.dev.', 'config.json was also updated.', ['/Users/me/dir/com.aiterm.dev'], ['config.json']],
      ['Check /Users/me/dir/com.aiterm.dev.', 'go build', ['/Users/me/dir/com.aiterm.dev'], []],
      ['Check /Users/me/dir/com.aiterm.dev.', 'bash scripts/run.sh', ['/Users/me/dir/com.aiterm.dev'], ['scripts/run.sh']],
      ['Check /Users/me/dir/com.aiterm.dev.', 'check the logs.', ['/Users/me/dir/com.aiterm.dev'], []],
      // Pre-existing #1: `isCommonAbsoluteRoot` strips trailing punctuation (`/tmp.`) across all callers
      ['Check /Users/me/app.ts', '/tmp. is writable', ['/Users/me/app.ts'], ['/tmp']],
      ['Check /Users/me/Makefile', '/tmp. is writable', ['/Users/me/Makefile'], ['/tmp']],
      ['Check /Users/me/dir', '/tmp. is writable', ['/Users/me/dir'], ['/tmp']],
      // Pre-existing #2: `.css.` / `.svelte.` only accept `.test`/`.spec`/`.d` + `.ts`/`.js`, not `config.json` / `server.ts`
      ['Check src/styles.css.', 'config.json was updated.', ['src/styles.css'], ['config.json']],
      ['Check src/App.svelte.', 'server.ts was updated.', ['src/App.svelte'], ['server.ts']],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }

    // Multi-dot source files starting with `EXTRA_REVERSE_DNS_TLDS` still stitch (`app.v1.config.` + `local.ts`)
    const cfg = 'Check src/app.v1.config.';
    const bufCfg = makeBuffer([cfg, 'local.ts for details'], cfg.length);
    for (const lineNum of [1, 2]) {
      expect(detectFileLinks(bufCfg, lineNum, cfg.length).map((l) => l.text)).toEqual([
        'src/app.v1.config.local.ts',
      ]);
    }
  });

  // --- Regression tests for Round 16 code review findings ---

  it('checks numeric versions before reverse-DNS and isolates strict reverse-DNS from multi-dot qualifiers (Round 16)', () => {
    const stitchCases: Array<[string, string, string]> = [
      // #1: Dot-separated versioned filenames starting with EXTRA_REVERSE_DNS_TLDS (`app`, `dev`, `io`)
      ['See releases/app.1.2.', '3.json', 'releases/app.1.2.3.json'],
      ['See dist/dev.2.0.', '1.js', 'dist/dev.2.0.1.js'],
      // #2a: `com.example.` (`example` is in MULTI_DOT_SEGMENTS) + `app.log`
      ['See /Users/me/Library/Logs/com.example.', 'app.log', '/Users/me/Library/Logs/com.example.app.log'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    const sepCases: Array<[string, string, string[], string[]]> = [
      // #2b: Strict reverse-DNS ending in MULTI_DOT_SEGMENTS (`example`, `prod`) must not glue code/prose
      ['Check /Users/me/dir/com.example.', 'server.ts handles routing.', ['/Users/me/dir/com.example'], ['server.ts']],
      ['Check /Users/me/dir/com.aiterm.prod.', 'config.json was updated.', ['/Users/me/dir/com.aiterm.prod'], ['config.json']],
      ['Check /Users/me/dir/com.aiterm.prod.', 'check the logs.', ['/Users/me/dir/com.aiterm.prod'], []],
      ['Check /Users/me/dir/com.aiterm.prod.', 'go build', ['/Users/me/dir/com.aiterm.prod'], []],
      // Pre-existing: Long (>8 char) reverse-DNS leaf segment (`application`) in Branch 3
      ['Check /Users/me/dir/com.example.application.', 'go build', ['/Users/me/dir/com.example.application'], []],
      ['Check /Users/me/dir/com.example.application.', 'bash scripts/run.sh', ['/Users/me/dir/com.example.application'], ['scripts/run.sh']],
      ['Check /Users/me/dir/com.example.application.', 'log output shows errors.', ['/Users/me/dir/com.example.application'], []],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }
  });

  // --- Regression tests for Round 17 code review findings ---

  it('preserves org/net multi-dot source files, excludes numeric versions from reverse-DNS, and blocks command extensions after numeric versions (Round 17)', () => {
    const stitchCases: Array<[string, string, string]> = [
      // #1: Module stems `org`/`net` with multi-dot qualifiers
      ['Check src/lib/net.test.', 'ts for details', 'src/lib/net.test.ts'],
      ['Check src/lib/org.svelte.', 'ts for details', 'src/lib/org.svelte.ts'],
      ['Check src/lib/org.svelte.', 'test.ts for details', 'src/lib/org.svelte.test.ts'],
      ['Check src/lib/net.config.', 'local.ts for details', 'src/lib/net.config.local.ts'],
      ['Check src/lib/net.config.local.', 'ts for details', 'src/lib/net.config.local.ts'],
      ['Check src/lib/net.module.css.', 'd.ts for details', 'src/lib/net.module.css.d.ts'],
      // Pre-existing #1a: Numeric version with `EXTRA_REVERSE_DNS_TLDS` stem + multi-dot suffix
      ['See dist/app.1.2.', 'min.js for prod', 'dist/app.1.2.min.js'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    const sepCases: Array<[string, string, string[], string[]]> = [
      // Pre-existing #1b: Numeric version starting with `app.` must not trigger reverse-DNS Branch 1
      ['Check releases/app.1.2.', 'client/App.tsx was updated.', ['releases/app.1.2'], ['client/App.tsx']],
      ['Check releases/app.1.2.', 'app/routes/page.tsx was updated.', ['releases/app.1.2'], ['app/routes/page.tsx']],
      // Pre-existing #2: Numeric version ending a sentence must not glue onto COMMAND_LIKE_EXTS
      ['Check /Users/me/dir/com.example.2.', 'go build', ['/Users/me/dir/com.example.2'], []],
      ['Check /Users/me/.nvm/versions/node/v20.18.1.', 'bash scripts/run.sh', ['/Users/me/.nvm/versions/node/v20.18.1'], ['scripts/run.sh']],
      ['See releases/app.1.2.', 'log output shows errors.', ['releases/app.1.2'], []],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }
  });

  // --- Regression tests for Round 18 code review findings ---

  it('uses mutually exclusive tail classification for numeric-containing reverse-DNS, org.example.*, org.v2.*, and EXTRA_REVERSE_DNS multi-dot files (Round 18)', () => {
    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1a: Middle numeric segment in reverse-DNS (`com.example.2.dev.`, `com.example.2.application.`)
      ['Check /Users/me/dir/com.example.2.dev.', 'go build', ['/Users/me/dir/com.example.2.dev'], []],
      ['Check /Users/me/dir/com.example.2.dev.', 'check the logs.', ['/Users/me/dir/com.example.2.dev'], []],
      ['Check /Users/me/dir/com.example.2.dev.', 'config.json was updated.', ['/Users/me/dir/com.example.2.dev'], ['config.json']],
      ['Check /Users/me/dir/com.example.2.application.', 'go build', ['/Users/me/dir/com.example.2.application'], []],
      // #1b: Trailing numeric version must not glue non-artifact filenames (`server.ts`, `config.json`)
      ['Check /Users/me/dir/com.example.2.', 'server.ts handles routing.', ['/Users/me/dir/com.example.2'], ['server.ts']],
      ['Check /Users/me/dir/com.example.2.', 'config.json was updated.', ['/Users/me/dir/com.example.2'], ['config.json']],
      ['Check releases/app.1.2.', 'server.ts handles routing.', ['releases/app.1.2'], ['server.ts']],
      ['Check releases/app.1.2.', 'config.json was updated.', ['releases/app.1.2'], ['config.json']],
      ['Check /Users/me/.nvm/versions/node/v20.18.1.', 'config.json was updated.', ['/Users/me/.nvm/versions/node/v20.18.1'], ['config.json']],
      // #2a: `org.example.*` stays reverse-DNS (blocks `server.ts`, `go`, `check`, `config.json`)
      ['Check /Users/me/dir/org.example.', 'server.ts handles routing.', ['/Users/me/dir/org.example'], ['server.ts']],
      ['Check /Users/me/dir/org.example.', 'go build', ['/Users/me/dir/org.example'], []],
      ['Check /Users/me/dir/org.example.', 'check the logs.', ['/Users/me/dir/org.example'], []],
      ['Check /Users/me/dir/org.example.prod.', 'config.json was updated.', ['/Users/me/dir/org.example.prod'], ['config.json']],
      ['Check /Users/me/dir/org.example.dev.', 'go build', ['/Users/me/dir/org.example.dev'], []],
      ['Check /Users/me/dir/org.example.application.', 'go build', ['/Users/me/dir/org.example.application'], []],
      // #2b: `org.v2.` must not trigger reverse-DNS Branch 1
      ['Check src/lib/org.v2.', 'client/App.tsx was updated.', ['src/lib/org.v2'], ['client/App.tsx']],
      // Pre-existing: `EXTRA_REVERSE_DNS_TLDS` multi-dot source files must not glue in Branch 1
      ['Check src/app.v1.config.', 'client/App.tsx was updated.', ['src/app.v1.config'], ['client/App.tsx']],
      ['Check src/app.v1.config.', 'app/routes/page.tsx was updated.', ['src/app.v1.config'], ['app/routes/page.tsx']],
      ['Check src/lib/app.config.local.', 'client/App.tsx was updated.', ['src/lib/app.config.local'], ['client/App.tsx']],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }

    const stitchCases: Array<[string, string, string]> = [
      // #2a: `org.example.` + `app.log`
      ['See /Users/me/Library/Logs/org.example.', 'app.log', '/Users/me/Library/Logs/org.example.app.log'],
      // #2b: `org.v2.` / `net.v2.` / `org.v2.test.`
      ['Check src/lib/org.v2.', 'ts for details', 'src/lib/org.v2.ts'],
      ['Check src/lib/net.v2.', 'graphql for schema', 'src/lib/net.v2.graphql'],
      ['Check src/lib/org.v2.test.', 'ts for details', 'src/lib/org.v2.test.ts'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }
  });

  // --- Regression tests for Round 19 code review findings ---

  it('prioritizes numeric-version over reverse-dns, checks all rest segments for code/version qualifiers, and guards dir-dot dotfiles (Round 19)', () => {
    const stitchCases: Array<[string, string, string]> = [
      // #1: Trailing numeric versions under reverse-DNS TLDs stay numeric-version across all 3 branches
      ['See /opt/org.apache.2.4.', '1/bin/httpd', '/opt/org.apache.2.4.1/bin/httpd'],
      ['See /opt/com.example.1.2.', '3/bin/app', '/opt/com.example.1.2.3/bin/app'],
      ['See releases/com.example.1.2.', '3.json', 'releases/com.example.1.2.3.json'],
      ['See dist/io.socket.4.7.', 'min.js for prod', 'dist/io.socket.4.7.min.js'],
      ['See releases/com.example.1.2.', 'json for details', 'releases/com.example.1.2.json'],
      // #2: 3+ segment EXTRA_REVERSE_DNS_TLDS / DOMAIN_OR_STEM_TLDS files with code/version qualifier after 2nd segment
      ['Check src/app.dev.config.', 'ts for details', 'src/app.dev.config.ts'],
      ['Check src/app.auth.test.', 'ts for details', 'src/app.auth.test.ts'],
      ['Check src/app.api.v2.', 'graphql for schema', 'src/app.api.v2.graphql'],
      ['Check src/app.dev.config.', 'local.ts for details', 'src/app.dev.config.local.ts'],
      ['Check src/org.auth.test.', 'ts for details', 'src/org.auth.test.ts'],
      ['Check src/net.http.spec.', 'ts for details', 'src/net.http.spec.ts'],
      // #3: Dotfiles ending in multi-dot dir suffixes (`.dev`, `.d`) still stitch
      ['Check /Users/me/proj/.env.dev.', 'json was updated.', '/Users/me/proj/.env.dev.json'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1: Middle-numeric reverse-DNS under DOMAIN_OR_STEM_TLDS still stays reverse-DNS
      ['Check /Users/me/dir/org.example.2.dev.', 'go build', ['/Users/me/dir/org.example.2.dev'], []],
      ['Check /Users/me/dir/org.example.2.application.', 'go build', ['/Users/me/dir/org.example.2.application'], []],
      // #1: Numeric versions under reverse-DNS TLDs still block non-version continuations
      ['Check /Users/me/dir/com.example.2.', 'client/App.tsx was updated.', ['/Users/me/dir/com.example.2'], ['client/App.tsx']],
      // #2: 3+ segment code/version files must not glue in Branch 1
      ['Check src/app.dev.config.', 'client/App.tsx was updated.', ['src/app.dev.config'], ['client/App.tsx']],
      ['Check src/app.local.config.', 'client/App.tsx was updated.', ['src/app.local.config'], ['client/App.tsx']],
      ['Check src/app.auth.test.', 'client/App.tsx was updated.', ['src/app.auth.test'], ['client/App.tsx']],
      ['Check src/app.api.v2.', 'client/App.tsx was updated.', ['src/app.api.v2'], ['client/App.tsx']],
      ['Check src/org.auth.test.', 'client/App.tsx was updated.', ['src/org.auth.test'], ['client/App.tsx']],
      ['Check src/net.http.spec.', 'client/App.tsx was updated.', ['src/net.http.spec'], ['client/App.tsx']],
      // #3: Hidden dotfiles ending in non-multi-dot DIR_DOT_SUFFIXES stay dir-dot in Branch 3
      ['Check /Users/me/proj/.wt.noindex.', 'md files are skipped.', ['/Users/me/proj/.wt.noindex'], []],
      ['Check /Users/me/proj/.foo.git.', 'json files are skipped.', ['/Users/me/proj/.foo.git'], []],
      ['Check /Users/me/proj/.MyApp.app.', 'json files are skipped.', ['/Users/me/proj/.MyApp.app'], []],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }
  });

  // --- Regression tests for Round 20 code review findings ---

  it('preserves 2nd-segment-numeric stems, interior-qualifier reverse-DNS paths, and single-dot hidden dirs (Round 20)', () => {
    const stitchCases: Array<[string, string, string]> = [
      // #1: 2nd-segment-numeric filenames under EXTRA_REVERSE_DNS_TLDS / DOMAIN_OR_STEM_TLDS
      ['Check src/app.1.2.dev.', 'ts for details', 'src/app.1.2.dev.ts'],
      ['Check src/app.1.local.', 'ts for details', 'src/app.1.local.ts'],
      ['Check src/org.1.prod.', 'json for details', 'src/org.1.prod.json'],
      ['Check dist/dev.2.0.dist.', 'js for prod', 'dist/dev.2.0.dist.js'],
      ['Check releases/app.1.2.bak.', 'json for details', 'releases/app.1.2.bak.json'],
      ['Check src/app.1.local.', 'dev.ts for details', 'src/app.1.local.dev.ts'],
    ];
    for (const [line1, line2, expected] of stitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }

    const sepCases: Array<[string, string, string[], string[]]> = [
      // #1: 2nd-segment-numeric stems must not glue in Branch 1
      ['Check src/app.1.local.', 'client/App.tsx was updated.', ['src/app.1.local'], ['client/App.tsx']],
      ['Check releases/app.1.2.beta.', 'app/routes/page.tsx was updated.', ['releases/app.1.2.beta'], ['app/routes/page.tsx']],
      ['Check src/org.2.local.', 'client/App.tsx was updated.', ['src/org.2.local'], ['client/App.tsx']],
      // #2: Reverse-DNS paths with interior `v2`/`server`/`client` and non-qualifier leaf stay reverse-DNS
      ['Check /Users/me/dir/org.example.v2.application.', 'go build', ['/Users/me/dir/org.example.v2.application'], []],
      ['Check /Users/me/dir/org.example.server.application.', 'config.json was updated.', ['/Users/me/dir/org.example.server.application'], ['config.json']],
      ['Check /Users/me/dir/org.example.v2.dev.', 'go build', ['/Users/me/dir/org.example.v2.dev'], []],
      ['Check /Users/me/dir/org.example.v2.dev.', 'check the logs.', ['/Users/me/dir/org.example.v2.dev'], []],
      ['Check /Users/me/dir/org.example.v2.dev.', 'config.json was updated.', ['/Users/me/dir/org.example.v2.dev'], ['config.json']],
      ['Check /Users/me/dir/org.example.server.dev.', 'go build', ['/Users/me/dir/org.example.server.dev'], []],
      ['Check /Users/me/dir/io.example.client.dev.', 'go build', ['/Users/me/dir/io.example.client.dev'], []],
      // Pre-existing: Single-dot hidden directory names (`.git.`, `.noindex.`, `.bundle.`, `.dev.`, `.d.`) stay dir-dot in Branch 3
      ['Check /Users/me/proj/.git.', 'md files are skipped.', ['/Users/me/proj/.git'], []],
      ['Check /Users/me/proj/.git.', 'json files are skipped.', ['/Users/me/proj/.git'], []],
      ['Check /Users/me/proj/.noindex.', 'md files are skipped.', ['/Users/me/proj/.noindex'], []],
      ['Check /Users/me/proj/.bundle.', 'md files are skipped.', ['/Users/me/proj/.bundle'], []],
      ['Check /Users/me/proj/.bundle.', 'json files are skipped.', ['/Users/me/proj/.bundle'], []],
      ['Check /Users/me/proj/.dev.', 'md files are skipped.', ['/Users/me/proj/.dev'], []],
      ['Check /Users/me/proj/.d.', 'md files are skipped.', ['/Users/me/proj/.d'], []],
      // Round 21: 4+ segment multi-dot filenames with interior FILE_ONLY_QUALIFIERS must not glue in Branch 1
      ['Check src/app.dev.config.local.', 'client/App.tsx was updated.', ['src/app.dev.config.local'], ['client/App.tsx']],
      ['Check src/app.dev.config.local.', 'app/routes/page.tsx was updated.', ['src/app.dev.config.local'], ['app/routes/page.tsx']],
      ['Check src/org.auth.config.local.', 'client/App.tsx was updated.', ['src/org.auth.config.local'], ['client/App.tsx']],
      // Round 22: 4+ segment interior FILE_ONLY_QUALIFIERS with non-multi-dot leaf stay other-ext (no Branch 1 glue)
      ['Check src/app.auth.config.beta.', 'client/App.tsx was updated.', ['src/app.auth.config.beta'], ['client/App.tsx']],
      ['Check src/app.auth.config.beta.', 'app/routes/page.tsx was updated.', ['src/app.auth.config.beta'], ['app/routes/page.tsx']],
      ['Check src/app.auth.config.production.', 'client/App.tsx was updated.', ['src/app.auth.config.production'], ['client/App.tsx']],
      ['Check src/org.auth.test.canary.', 'client/App.tsx was updated.', ['src/org.auth.test.canary'], ['client/App.tsx']],
      // Round 22 Pre-existing: Multi-dot dotfiles with >8-char or hyphenated leaf stay separate in Branch 3
      ['Check /Users/me/app/.settings.properties.', 'json is preferred.', ['/Users/me/app/.settings.properties'], []],
      ['Check /Users/me/proj/.env.production.', 'md files are skipped.', ['/Users/me/proj/.env.production'], []],
      ['Check /Users/me/proj/.env.foo-bar.', 'json is preferred.', ['/Users/me/proj/.env.foo-bar'], []],
    ];
    for (const [line1, line2, exp1, exp2] of sepCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      expect(detectFileLinks(buf, 1, cols).map((l) => l.text)).toEqual(exp1);
      expect(detectFileLinks(buf, 2, cols).map((l) => l.text)).toEqual(exp2);
    }

    const r21StitchCases: Array<[string, string, string]> = [
      ['Check src/app.dev.config.local.', 'ts for details', 'src/app.dev.config.local.ts'],
      ['Check src/org.auth.config.local.', 'ts for details', 'src/org.auth.config.local.ts'],
      ['Check src/app.auth.config.prod.', 'json for details', 'src/app.auth.config.prod.json'],
      ['Check src/app.auth.test.local.', 'ts for details', 'src/app.auth.test.local.ts'],
      ['Check src/app.dev.config.local.', 'dev.ts for details', 'src/app.dev.config.local.dev.ts'],
    ];
    for (const [line1, line2, expected] of r21StitchCases) {
      const cols = line1.length;
      const buf = makeBuffer([line1, line2], cols);
      for (const lineNum of [1, 2]) {
        expect(detectFileLinks(buf, lineNum, cols).map((l) => l.text)).toEqual([expected]);
      }
    }
  });
});
