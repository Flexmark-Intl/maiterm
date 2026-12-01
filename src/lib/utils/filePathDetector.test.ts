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
});
