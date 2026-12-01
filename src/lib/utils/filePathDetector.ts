import type { IBuffer, IBufferCell, IBufferLine, ILink, ILinkProvider, Terminal } from '@xterm/xterm';

/** Extensions we recognize as files (to reduce false positives) */
const FILE_EXTENSIONS = new Set([
  'ts', 'tsx', 'js', 'jsx', 'mjs', 'cjs', 'mts', 'cts',
  'rs', 'py', 'rb', 'go', 'java', 'c', 'cpp', 'h', 'hpp',
  'html', 'htm', 'css', 'scss', 'less', 'svelte', 'vue',
  'json', 'yaml', 'yml', 'toml', 'xml', 'svg',
  'md', 'mdx', 'txt', 'log', 'csv',
  'sql', 'sh', 'bash', 'zsh', 'fish',
  'conf', 'cfg', 'ini', 'env',
  'lock', 'dockerfile', 'makefile',
  'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'avif',
  'pdf',
]);

/** Well-known extensionless filenames */
const KNOWN_FILENAMES = new Set([
  'Makefile', 'Dockerfile', 'Containerfile', 'Vagrantfile', 'Procfile',
  'Gemfile', 'Rakefile', 'Brewfile', 'Justfile', 'Taskfile',
  'LICENSE', 'LICENCE', 'COPYING', 'AUTHORS', 'CONTRIBUTORS',
  'CHANGELOG', 'CHANGES', 'HISTORY', 'NEWS',
  'README', 'INSTALL', 'TODO', 'HACKING',
  'CMakeLists.txt',
  'configure', 'gradlew',
]);

/** Max lines to look above/below the hovered line when stitching wrapped paths */
const MAX_SPAN_LINES = 10;
/** Max characters in a stitched multi-line window (matches xterm WebLinksAddon) */
const MAX_SPAN_CHARS = 2048;

/**
 * Shell commands that take multiple space-separated path arguments.
 * Unquoted paths in command segments starting with these commands are never merged across spaces.
 */
const MULTI_ARG_COMMANDS = new Set([
  'cp', 'mv', 'ln', 'ls', 'rm', 'diff', 'rsync', 'scp', 'tar', 'install',
  'git', 'cat', 'head', 'tail', 'less', 'open', 'find', 'chmod', 'chown',
  'mkdir', 'rmdir', 'touch', 'grep', 'rg', 'fd', 'wc', 'stat', 'file',
]);

/** Wrapper commands skipped when identifying the command word of a shell segment */
const COMMAND_WRAPPERS = new Set(['sudo', 'env', 'command', 'time', 'nohup', 'exec', 'xargs']);

/** Common lowercase top-level project/system dirs that indicate a separate relative path arg */
const COMMON_PROJECT_DIRS = new Set([
  'src', 'lib', 'dist', 'build', 'out', 'test', 'tests', 'spec', 'docs',
  'bin', 'pkg', 'packages', 'app', 'apps', 'cmd', 'internal', 'node_modules',
  'target', 'vendor', 'public', 'assets', 'scripts', 'config', 'dest',
]);

/** Top-level POSIX root directories that indicate a new absolute path rather than a continuation */
const COMMON_ROOT_DIRS = new Set([
  'Users', 'home', 'tmp', 'var', 'etc', 'opt', 'usr', 'bin', 'sbin',
  'Library', 'System', 'Applications', 'Volumes', 'private', 'proc', 'dev', 'mnt',
]);

/** Directory names whose entries are executables (not spaced filenames in Pass 1) */
const BINARY_DIRS = new Set(['bin', 'sbin']);

/** Dot-suffixes that routinely belong to directories/bundles rather than leaf files */
const DIR_DOT_SUFFIXES = new Set(['app', 'noindex', 'd', 'git', 'bundle', 'framework', 'xcodeproj', 'xcworkspace']);

/** Common English words that indicate prose rather than a filename with spaces */
const PROSE_STOP_WORDS = new Set([
  'is', 'was', 'are', 'were', 'not', 'in', 'on', 'at', 'to', 'for',
  'from', 'with', 'and', 'or', 'the', 'of', 'by', 'as', 'if', 'into',
]);

/** Structural line prefixes that start a new list item, prompt, or diff/box line */
const STRUCTURAL_PREFIX_RE = /^(?:[●•◦▪▸▹*+>│├└─$%❯]|\d+[.)]|-)\s/;

/** Bullet / list prefix whose trailing column defines continuation indent */
const LIST_INDENT_RE = /^([ ]*(?:[●•◦▪▸▹\-*+>]|\d+[.)])[ ]+)/;

/** Leading wrapper punctuation stripped when classifying a token at line end */
const LEADING_DELIM_RE = /^['"`(\[{]+/;

/** Trailing punctuation stripped when classifying a token at line start */
const TRAILING_DELIM_RE = /[`'".,;:\)\]}?!]+$/;

/** Characters that terminate a path token at the end of a line */
const LINE_END_TERMINATOR_RE = /[,;)\]}'"`?!:]$/;

/** Characters that cannot appear inside a delimited file path */
const DISALLOWED_PATH_CHARS_RE = /[\t|;&<>$`=:?,!→←⇒•·]/;

/** Characters that may appear immediately before a Pass 1 styled run or Pass 2 opening quote */
const LEFT_BOUNDARY_RE = /[\s'"({\[,:=]/;

/** Characters that may appear immediately after a Pass 1 styled run (token boundary) */
const RIGHT_BOUNDARY_RE = /[\s'"\)\]},;:?!]/;

/**
 * Single pre-compiled regex combining all file path patterns.
 * Uses alternation with all patterns captured in group 1 via outer parens.
 * Order matters — more specific patterns first.
 *
 * Allows backslash-escaped spaces (`\ `) inside paths, plus `+`, `@`, `~`, and
 * Unicode letters/numbers (`\p{L}\p{N}`). Relative `dir/file` paths must start
 * with `[\p{L}\p{N}_@]` (never `-` or `+`), avoiding CLI flags like `-I/usr/include`
 * and symbolic tokens like `+/-`.
 *
 * Note: ls -l output is NOT handled here. The `l` shell function emits
 * OSC 8 hyperlinks which xterm.js handles natively via linkHandler.
 */
const WORD_CHAR = '[\\p{L}\\p{N}_]';
const PATH_SEG = `(?:\\\\ |[\\p{L}\\p{N}_.\\-+@~])`;
const PATH_BODY = `(?:\\\\ |[\\p{L}\\p{N}_.\\-+@~\\/])`;
const COMBINED_PATTERN = new RegExp(
  '(?:^|[\\s\'"({\\[,:=])(' +
    // Absolute or home paths: /foo/bar or ~/foo/bar
    `(?:~\\/|\\/)${PATH_BODY}+` +
    '|' +
    // Relative paths: ./foo, ../foo, or dir/file patterns (leading word char or @)
    `\\.\\.\\/${PATH_BODY}+|\\.\\/${PATH_BODY}+|[\\p{L}\\p{N}_@]${PATH_SEG}*\\/${PATH_BODY}+` +
    '|' +
    // Bare filenames with extension: package.json, CHANGELOG.md, +page.svelte
    `[.\\p{L}\\p{N}_+]${PATH_SEG}*\\.${WORD_CHAR}+` +
    '|' +
    // Dotfiles without extension: .gitignore, .bashrc, .env
    '\\.[a-zA-Z][\\w.\\-]*' +
    '|' +
    // Known extensionless filenames
    '(?:Makefile|Dockerfile|Containerfile|Vagrantfile|Procfile|Gemfile|Rakefile|Brewfile|Justfile|Taskfile|LICENSE|LICENCE|COPYING|AUTHORS|CONTRIBUTORS|CHANGELOG|CHANGES|HISTORY|NEWS|README|INSTALL|TODO|HACKING|configure|gradlew)' +
  ')(?=[\\s\'"\\)\\],:;?!]|$)',
  'gu',
);

/**
 * TitleCase directory continuation immediately following a single space in an unquoted
 * unstyled absolute path (e.g. `Application Support/com.aiterm.app/...`,
 * `Mobile Documents/iCloud Drive/...`). Excludes `?` and `!` so trailing sentence
 * punctuation is never swallowed.
 */
const SPACE_CONTINUATION_RE = /^ ([A-Z][^\s\/'"()\[\]{},;:<>|&`?!\\-]*\/(?:\\ |[^\s'"()\[\]{},;:<>|&`?!])+)/;

/** Trailing `:line`, `:line:col`, or `:line-line` suffix */
const LINE_SUFFIX_RE = /:\d+(?:[:\-]\d+)*$/;

/** Trailing sentence/list punctuation stripped from delimited spans */
const TRAILING_PUNCT_RE = /[.,;:?!]+$/;

function hasKnownExtensionStrict(path: string): boolean {
  const dot = path.lastIndexOf('.');
  if (dot === -1) return false;
  const slash = path.lastIndexOf('/');
  if (dot < slash) return false;
  const ext = path.slice(dot + 1).toLowerCase();
  return FILE_EXTENSIONS.has(ext);
}

function hasKnownExtension(path: string): boolean {
  return hasKnownExtensionStrict(path.replace(TRAILING_DELIM_RE, ''));
}

/**
 * True when `path` ends with a plausible file extension (including extensions outside
 * `FILE_EXTENSIONS`, such as `.graphql`, `.swift`, `.wasm`), excluding known directory
 * suffixes like `.app` / `.noindex` / `.d`.
 */
function hasPlausibleFileExtension(path: string): boolean {
  const clean = path.replace(TRAILING_DELIM_RE, '');
  const dot = clean.lastIndexOf('.');
  if (dot === -1) return false;
  const slash = clean.lastIndexOf('/');
  if (dot <= slash + 1) return false; // ignore dotfiles like `.env`
  const ext = clean.slice(dot + 1).toLowerCase();
  if (DIR_DOT_SUFFIXES.has(ext)) return false;
  return /^[a-z][a-z0-9]{0,7}$/.test(ext);
}

function isDotfile(path: string): boolean {
  const name = path.includes('/') ? path.split('/').pop()! : path;
  return name.startsWith('.') && name.length > 1 && name !== '..';
}

function isKnownFilenameStrict(path: string): boolean {
  const name = path.includes('/') ? path.split('/').pop()! : path;
  return KNOWN_FILENAMES.has(name);
}

function isKnownFilename(path: string): boolean {
  return isKnownFilenameStrict(path.replace(TRAILING_DELIM_RE, ''));
}

function isLikelyFile(path: string): boolean {
  if (path.startsWith('//')) return false;
  if (hasKnownExtensionStrict(path)) return true;
  if (isDotfile(path)) return true;
  if (isKnownFilenameStrict(path)) return true;
  if (path.includes('/')) return true;
  return false;
}

function isAbsoluteOrHomePath(token: string): boolean {
  return (token.startsWith('/') && !token.startsWith('//')) || token.startsWith('~/');
}

function startsNewPathRoot(token: string): boolean {
  return (
    token.startsWith('/') ||
    token.startsWith('~/') ||
    token.startsWith('./') ||
    token.startsWith('../')
  );
}

function isCommonAbsoluteRoot(token: string): boolean {
  if (!token.startsWith('/')) return false;
  const rest = token.slice(1);
  const slash = rest.indexOf('/');
  const first = slash === -1 ? rest : rest.slice(0, slash);
  return COMMON_ROOT_DIRS.has(first);
}

/** True when `token` begins a brand-new path (`~/`, `./`, `../`, or `/Users/...`) rather than a mid-path `/sub` wrap */
function isSeparatePathStart(token: string): boolean {
  return startsNewPathRoot(token) && (!token.startsWith('/') || isCommonAbsoluteRoot(token));
}

function isTitleOrBrandSegment(seg: string): boolean {
  return /^[A-Z]|^[a-z][A-Z]/.test(seg);
}

/**
 * Determine whether `pathStartIdx` in `text` sits inside a shell command segment
 * invoking a multi-argument file command (e.g. `cp`, `mv`, `diff`, `ls`, `git`).
 * Handles multi-word prompts (`user@host dir % cp ...`), command chains (`&&`, `;`, `|`),
 * wrappers (`sudo`, `env`, `time`), and leading `VAR=val` assignments.
 */
function isInShellCommandSegment(text: string, pathStartIdx: number): boolean {
  const prefix = text.slice(0, pathStartIdx);
  if (!prefix.trim()) return false;

  // Isolate the current command segment after the last shell separator (`&&`, `||`, `;`, `|`)
  // or prompt delimiter (`$ `, `% `, `❯ `, `# `).
  let segStart = 0;
  const sepRe = /(?:&&|\|\||[;|]|[$%❯#]\s+)/g;
  let m: RegExpExecArray | null;
  while ((m = sepRe.exec(prefix)) !== null) {
    segStart = m.index + m[0].length;
  }

  const segment = prefix.slice(segStart).trim();
  if (!segment) return false;

  const tokens = segment.split(/\s+/);
  for (const rawTok of tokens) {
    // Skip env assignments (`FOO=bar`) and wrapper commands (`sudo`, `env`, `time`, ...)
    if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(rawTok)) continue;
    const base = rawTok.includes('/') ? rawTok.slice(rawTok.lastIndexOf('/') + 1) : rawTok;
    if (COMMAND_WRAPPERS.has(base)) continue;
    if (rawTok.startsWith('-')) continue;
    return MULTI_ARG_COMMANDS.has(base);
  }
  return false;
}

function unescapePathSpaces(path: string): string {
  return path.replace(/\\ /g, ' ');
}

function cellStyleKey(cell: IBufferCell): { key: string; isDefault: boolean } {
  const fgMode = cell.getFgColorMode();
  const fg = cell.getFgColor();
  const bgMode = cell.getBgColorMode();
  const bg = cell.getBgColor();
  const isDefault = cell.isFgDefault() && cell.isBgDefault();
  return { key: `${fgMode}:${fg}|${bgMode}:${bg}`, isDefault };
}

function hasBalancedBrackets(s: string): boolean {
  const stack: string[] = [];
  const openToClose: Record<string, string> = { '(': ')', '[': ']', '{': '}' };
  const closers = new Set([')', ']', '}']);
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    if (openToClose[ch]) {
      stack.push(openToClose[ch]);
    } else if (closers.has(ch)) {
      if (stack.length === 0 || stack[stack.length - 1] !== ch) return false;
      stack.pop();
    }
  }
  return stack.length === 0;
}

/** True when the delimiter at `s` actually pairs with the closing delimiter at `e - 1` */
function outerPairMatches(text: string, s: number, e: number): boolean {
  if (e - s < 2) return false;
  const open = text[s];
  const close = text[e - 1];
  if (open === '"' || open === "'" || open === '`') {
    if (close !== open) return false;
    for (let i = s + 1; i < e - 1; i++) {
      if (text[i] === '\\' && open === '"') {
        i++;
        continue;
      }
      if (text[i] === open) return false;
    }
    return true;
  }
  const bracketClose: Record<string, string> = { '(': ')', '[': ']', '{': '}' };
  if (bracketClose[open] !== close) return false;
  let depth = 0;
  for (let i = s; i < e; i++) {
    if (text[i] === open) depth++;
    else if (text[i] === close) depth--;
    if (depth === 0 && i < e - 1) return false;
  }
  return depth === 0;
}

interface RowInfo {
  row: number;
  raw: string;
  isWrapped: boolean;
  indent: number;
  contentMargin: number;
  trimmed: string;
  endCol: number;
  firstCellWidth: number;
  cellCols: number[];
  cellWidths: number[];
  cellStyles: string[];
  cellIsDefault: boolean[];
  firstStyle: string;
  lastStyle: string;
  firstIsDefault: boolean;
  lastIsDefault: boolean;
  /** True when every non-space cell on the row shares the same non-default style */
  wholeLineStyled: boolean;
}

type JoinKind = 'none' | 'concat' | 'space' | 'multi-space';

function readRow(buffer: IBuffer, row: number, nullCell: IBufferCell): RowInfo | null {
  const line: IBufferLine | undefined = buffer.getLine(row);
  if (!line) return null;

  // Walk cells once to capture exact cell columns, widths, and style keys
  // alongside the right-trimmed string.
  const chars: string[] = [];
  const cellCols: number[] = [];
  const cellWidths: number[] = [];
  const cellStyles: string[] = [];
  const cellIsDefault: boolean[] = [];

  let lastNonSpaceStrLen = 0;
  let endCol = 0;
  let firstCellWidth = 1;

  for (let col = 0; col < line.length; col++) {
    const cell = line.getCell(col, nullCell);
    if (!cell) break;
    const width = cell.getWidth();
    if (col === 0 && width > 0) firstCellWidth = width;
    if (width === 0) continue; // trailing spacer of a wide character

    const ch = cell.getChars() || ' ';
    const { key, isDefault } = cellStyleKey(cell);

    chars.push(ch);
    for (let u = 0; u < ch.length; u++) {
      cellCols.push(col);
      cellWidths.push(width);
      cellStyles.push(key);
      cellIsDefault.push(isDefault);
    }

    if (ch !== ' ' && ch !== '\t' && ch !== '\0') {
      lastNonSpaceStrLen = cellCols.length;
      endCol = col + width;
    }
  }

  const raw = chars.join('').slice(0, lastNonSpaceStrLen);
  cellCols.length = lastNonSpaceStrLen;
  cellWidths.length = lastNonSpaceStrLen;
  cellStyles.length = lastNonSpaceStrLen;
  cellIsDefault.length = lastNonSpaceStrLen;

  let indent = 0;
  while (indent < raw.length && raw[indent] === ' ') indent++;
  const trimmed = raw.slice(indent);

  const listMatch = LIST_INDENT_RE.exec(raw);
  const contentMargin = listMatch ? listMatch[1].length : indent;

  const firstStyle = indent < cellStyles.length ? cellStyles[indent] : '';
  const lastStyle = raw.length > 0 ? cellStyles[raw.length - 1] : '';
  const firstIsDefault = indent < cellIsDefault.length ? cellIsDefault[indent] : true;
  const lastIsDefault = raw.length > 0 ? cellIsDefault[raw.length - 1] : true;

  let wholeLineStyled = !firstIsDefault && trimmed.length > 0;
  if (wholeLineStyled) {
    for (let i = indent; i < raw.length; i++) {
      if (raw[i] !== ' ' && cellStyles[i] !== firstStyle) {
        wholeLineStyled = false;
        break;
      }
    }
  }

  return {
    row,
    raw,
    isWrapped: line.isWrapped,
    indent,
    contentMargin,
    trimmed,
    endCol,
    firstCellWidth,
    cellCols,
    cellWidths,
    cellStyles,
    cellIsDefault,
    firstStyle,
    lastStyle,
    firstIsDefault,
    lastIsDefault,
    wholeLineStyled,
  };
}

function getTailToken(trimmed: string): string {
  const sp = trimmed.lastIndexOf(' ');
  return sp === -1 ? trimmed : trimmed.slice(sp + 1);
}

function getHeadToken(trimmed: string): string {
  const sp = trimmed.indexOf(' ');
  return sp === -1 ? trimmed : trimmed.slice(0, sp);
}

/**
 * Check whether `trimmed` ends inside an unclosed quote (`"`, `'`, `` ` ``)
 * whose opened content starts like a file path.
 */
function hasUnclosedQuotedPath(trimmed: string): boolean {
  let openQuote: string | null = null;
  let openIdx = -1;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === '\\' && openQuote === '"') {
      i++;
      continue;
    }
    if (openQuote === null) {
      if ((ch === '"' || ch === "'" || ch === '`') && (i === 0 || LEFT_BOUNDARY_RE.test(trimmed[i - 1]))) {
        openQuote = ch;
        openIdx = i;
      }
    } else if (ch === openQuote) {
      openQuote = null;
      openIdx = -1;
    }
  }
  if (openQuote === null || openIdx === -1) return false;
  const inside = trimmed.slice(openIdx + 1);
  return startsNewPathRoot(inside) || inside.includes('/');
}

interface JoinContext {
  /** Base paragraph left margin (prevents a spilled-space row from shifting margin for rows below) */
  expectedMargin?: number;
  /**
   * True when an ancestor row already opened an inline-styled span (`!wholeLineStyled`)
   * in the same non-default style, allowing space-free middle rows wrapped inside a narrower
   * TUI column to continue across consecutive `wholeLineStyled` rows.
   */
  inOpenedInlineSpan?: boolean;
}

/**
 * Determine whether `next` is a wrapped continuation of `cur` and whether
 * the join needs an inserted space (`'space'`), multiple spaces (`'multi-space'`),
 * or direct concatenation (`'concat'`).
 */
function joinRelation(
  cur: RowInfo,
  next: RowInfo,
  cols: number,
  ctx: JoinContext = {},
): JoinKind {
  if (!cur.trimmed || !next.trimmed) return 'none';

  // Native xterm soft wrap (preserved when xterm itself wraps text)
  if (next.isWrapped) {
    if (cur.endCol >= cols) return 'concat';
    // A wide character that didn't fit at `cols - 1` leaves a 1-cell blank spacer
    // and starts at col 0 of `next` with width 2 — no space existed in the stream.
    if (cur.endCol === cols - 1 && next.firstCellWidth === 2) return 'concat';
    // Single trailing space vs multi-space padding (preserve multi-space so
    // tabular/padded columns cannot be merged as a single-space path).
    return cur.endCol === cols - 1 ? 'space' : 'multi-space';
  }

  // New list item, prompt, or box-drawing line is never a continuation
  if (STRUCTURAL_PREFIX_RE.test(next.trimmed)) return 'none';

  const margin = ctx.expectedMargin ?? cur.contentMargin;
  const spilledLeadingSpace = next.indent === margin + 1 && cur.endCol >= cols - 1;
  if (next.indent !== margin && !spilledLeadingSpace) return 'none';

  // Unless a raw col-0 full-width wrap (e.g. `rg --color` highlighting a substring),
  // require matching cell styles across the line break.
  const rawFullWidth = cur.endCol >= cols && cur.indent === 0 && next.indent === 0;
  if (!rawFullWidth && cur.lastStyle !== next.firstStyle) return 'none';

  const tailToken = getTailToken(cur.trimmed);
  const cleanTail = tailToken.replace(LEADING_DELIM_RE, '');
  const headToken = getHeadToken(next.trimmed);
  const cleanHead = headToken.replace(TRAILING_DELIM_RE, '');

  // If the previous line ends with terminating punctuation, do not join
  if (LINE_END_TERMINATOR_RE.test(tailToken)) return 'none';

  const sameNonDefaultStyle = !cur.lastIsDefault && cur.lastStyle === next.firstStyle;
  const inlineSpanActive =
    sameNonDefaultStyle &&
    (!cur.wholeLineStyled || !next.wholeLineStyled || !!ctx.inOpenedInlineSpan);

  // --- Inline styled span continuation (e.g. Claude Code inline code) ---
  if (inlineSpanActive) {
    if (spilledLeadingSpace) return 'space';

    const tailCompleted =
      hasKnownExtension(cleanTail) ||
      hasPlausibleFileExtension(cleanTail) ||
      isKnownFilename(cleanTail);

    // Exact full-width wrap inside an inline-code span
    if (cur.endCol >= cols) {
      if (tailCompleted) {
        const splitExt =
          !cleanHead.includes('/') && !cleanHead.includes('.') && hasKnownExtension(cleanTail + cleanHead);
        const extCont =
          splitExt ||
          (headToken.startsWith('.') && !startsNewPathRoot(headToken)) ||
          (headToken.startsWith('/') && !isCommonAbsoluteRoot(headToken));
        return extCont ? 'concat' : 'none';
      }
      if (isSeparatePathStart(headToken)) {
        return 'none';
      }
      return 'concat';
    }

    // Narrower-column mid-token hard wrap inside an inline-code span:
    // an uninterrupted space-free row >= 40 cols (e.g. middle row of a 3+ line
    // wrapped inline-code path in a 200-col terminal)
    if (!cur.trimmed.includes(' ') && cur.endCol >= 40) {
      if (tailCompleted || isSeparatePathStart(headToken)) {
        return 'none';
      }
      return 'concat';
    }

    // Word-wrapped at a space inside an inline-styled path (e.g. `.../Application\nSupport/...`)
    if (
      !startsNewPathRoot(headToken) &&
      !tailCompleted &&
      (startsNewPathRoot(cleanTail) || cleanTail.includes('/')) &&
      (cur.endCol + 1 + headToken.length > cols || headToken.includes('/') || hasKnownExtension(cleanHead))
    ) {
      return 'space';
    }

    return 'none';
  }

  // --- Unstyled (or whole-line styled) continuation ---

  // Spilled single leading space after a full-width line (e.g. `.../Application` at col `cols`
  // followed by ` Support/com.aiterm.app/...`)
  if (spilledLeadingSpace) {
    if (
      !startsNewPathRoot(headToken) &&
      !hasKnownExtension(cleanTail) &&
      !hasPlausibleFileExtension(cleanTail) &&
      !isKnownFilename(cleanTail) &&
      (startsNewPathRoot(cleanTail) || cleanTail.includes('/')) &&
      (headToken.includes('/') || hasKnownExtension(cleanHead))
    ) {
      return 'space';
    }
    return 'none';
  }

  // Full-width mid-token wrap: require strictly `cur.endCol >= cols` (or a 1-cell wide-char
  // spacer with `next.firstCellWidth === 2`). Never concat lines that ended short of `cols`,
  // which avoids corrupting `server.js` + `on` -> `server.json` or gluing consecutive paths.
  const fullWidthWrap =
    cur.endCol >= cols || (cur.endCol === cols - 1 && next.firstCellWidth === 2);

  if (fullWidthWrap) {
    const tailPlausible =
      startsNewPathRoot(cleanTail) ||
      cleanTail.includes('/') ||
      !cur.trimmed.includes(' ');
    if (!tailPlausible) return 'none';

    const combined = cleanTail + cleanHead;

    // Never concat a new `~/`, `./`, `../`, or top-level `/Users/...` root onto a finished line
    if (isSeparatePathStart(headToken)) {
      return 'none';
    }

    // If `cleanTail` already ends with a file extension (`.ts`, `.md`, `.graphql`, etc.),
    // only concat when `headToken` clearly extends that filename (split ext `App.ts` + `x`,
    // compound ext `foo.d` + `.ts`, or subpath `foo.ts` + `/sub`).
    if (hasKnownExtension(cleanTail) || hasPlausibleFileExtension(cleanTail)) {
      const splitExt =
        !cleanHead.includes('/') && !cleanHead.includes('.') && hasKnownExtension(combined);
      const extContinuation =
        splitExt ||
        (headToken.startsWith('.') && !startsNewPathRoot(headToken)) ||
        (headToken.startsWith('/') && !isCommonAbsoluteRoot(headToken));
      return extContinuation ? 'concat' : 'none';
    }

    const headPlausible =
      cleanTail.endsWith('/') ||
      cleanTail.endsWith('.') ||
      cleanTail.endsWith('-') ||
      cleanTail.endsWith('_') ||
      headToken.startsWith('/') ||
      headToken.startsWith('.') ||
      headToken.startsWith('-') ||
      headToken.startsWith('_') ||
      headToken.includes('/') ||
      hasKnownExtension(combined) ||
      isKnownFilename(combined) ||
      !next.trimmed.includes(' ');

    return headPlausible ? 'concat' : 'none';
  }

  // Non-full-width word-wrap at a space:
  // 1) Inside an unclosed quoted path
  if (hasUnclosedQuotedPath(cur.trimmed)) {
    return 'space';
  }

  // 2) Unquoted TitleCase/brand absolute/home path wrapped at a space
  //    (e.g. `/Users/.../Library/Application\nSupport/com.aiterm.app/...`)
  if (
    isAbsoluteOrHomePath(cleanTail) &&
    !hasKnownExtension(cleanTail) &&
    !hasPlausibleFileExtension(cleanTail) &&
    !isKnownFilename(cleanTail) &&
    !startsNewPathRoot(headToken) &&
    !headToken.startsWith('-') &&
    headToken.includes('/') &&
    cur.endCol + 1 + headToken.length > cols
  ) {
    const tailStart = cur.trimmed.length - tailToken.length;
    if (!isInShellCommandSegment(cur.trimmed, tailStart)) {
      const tailSeg = cleanTail.slice(cleanTail.lastIndexOf('/') + 1);
      const headSeg = headToken.slice(0, headToken.indexOf('/'));
      if (isTitleOrBrandSegment(tailSeg) && /^[A-Z]/.test(headSeg)) {
        return 'space';
      }
    }
  }

  return 'none';
}

interface JoinedWindow {
  text: string;
  charRow: number[];
  charCol: number[];
  charWidth: number[];
  charStyle: string[];
  charIsDefault: boolean[];
  charWholeLineStyled: boolean[];
}

function buildJoinedWindow(rows: RowInfo[], joins: JoinKind[]): JoinedWindow {
  const parts: string[] = [];
  const charRow: number[] = [];
  const charCol: number[] = [];
  const charWidth: number[] = [];
  const charStyle: string[] = [];
  const charIsDefault: boolean[] = [];
  const charWholeLineStyled: boolean[] = [];

  function pushSyntheticSpaces(count: number, row: number): void {
    const prevStyle = charStyle.length > 0 ? charStyle[charStyle.length - 1] : '';
    const prevDefault = charIsDefault.length > 0 ? charIsDefault[charIsDefault.length - 1] : true;
    const prevWhole = charWholeLineStyled.length > 0 ? charWholeLineStyled[charWholeLineStyled.length - 1] : false;
    parts.push(' '.repeat(count));
    for (let k = 0; k < count; k++) {
      charRow.push(row);
      charCol.push(0);
      charWidth.push(1);
      charStyle.push(prevStyle);
      charIsDefault.push(prevDefault);
      charWholeLineStyled.push(prevWhole);
    }
  }

  for (let r = 0; r < rows.length; r++) {
    const info = rows[r];
    if (r > 0) {
      if (joins[r - 1] === 'space') {
        pushSyntheticSpaces(1, info.row);
      } else if (joins[r - 1] === 'multi-space') {
        pushSyntheticSpaces(2, info.row);
      }
    }

    const startOffset = r === 0 || info.isWrapped ? 0 : info.indent;
    const slice = info.raw.slice(startOffset);
    parts.push(slice);
    for (let i = startOffset; i < info.raw.length; i++) {
      charRow.push(info.row);
      charCol.push(info.cellCols[i]);
      charWidth.push(info.cellWidths[i]);
      charStyle.push(info.cellStyles[i]);
      charIsDefault.push(info.cellIsDefault[i]);
      charWholeLineStyled.push(info.wholeLineStyled);
    }
  }

  return {
    text: parts.join(''),
    charRow,
    charCol,
    charWidth,
    charStyle,
    charIsDefault,
    charWholeLineStyled,
  };
}

/**
 * Validate whether a delimited (inline-styled or quoted) span represents a single file path,
 * including paths with spaces like `/Users/me/Library/Application Support/foo/bar.png`.
 *
 * `quoted`: true for explicit quotes (`"..."`, `'...'`, `` `...` ``), which may safely hold
 * relative spaced paths (`'docs/My Notes/plan.md'`). Inline-styled spans without quotes
 * only allow spaces on absolute/home paths so inline commands like `` `./bin/vitest src/a.ts` ``
 * or prose like `` `src/foo/bar imports baz.ts` `` are never merged into one link.
 */
function isSingleDelimitedPath(candidate: string, quoted: boolean): boolean {
  if (!candidate || candidate.length < 2) return false;
  if (/^[a-zA-Z][a-zA-Z0-9+.\-]*:\/\//.test(candidate)) return false;
  if (candidate.startsWith('//')) return false;
  if (DISALLOWED_PATH_CHARS_RE.test(candidate)) return false;
  if (!hasBalancedBrackets(candidate)) return false;

  if (!candidate.includes(' ')) {
    if (candidate.startsWith('-')) return false;
    return isLikelyFile(candidate);
  }

  // Never allow consecutive spaces (tabular columns / padded output)
  if (candidate.includes('  ')) return false;

  // Reject shell commands, CLI flags, or multiple space-separated path roots
  if (/ (?:\/|~\/|\.\/|\.\.\/|-)/.test(candidate)) return false;
  if (candidate.startsWith('-')) return false;

  // Unquoted inline-styled spans with spaces must be absolute or home paths
  if (!quoted && !isAbsoluteOrHomePath(candidate)) return false;

  // First space-separated word must already look like a path (contains `/`)
  const firstSpace = candidate.indexOf(' ');
  const firstWord = candidate.slice(0, firstSpace);
  if (!firstWord.includes('/')) return false;

  // No space-separated word before the last may already be a complete filename (or file:line)
  const words = candidate.split(' ');
  for (let i = 0; i < words.length - 1; i++) {
    const w = words[i].replace(LINE_SUFFIX_RE, '');
    if (hasKnownExtensionStrict(w) || isKnownFilenameStrict(w)) return false;
  }

  // For unquoted styled spans, reject a space followed by a common lowercase project root
  // (`src/a.ts`, `lib/b.ts`, etc.) which indicates a second path argument.
  if (!quoted) {
    for (let i = 1; i < words.length; i++) {
      const w = words[i];
      const slash = w.indexOf('/');
      if (slash > 0 && COMMON_PROJECT_DIRS.has(w.slice(0, slash))) {
        return false;
      }
    }
  }

  const lastSlash = candidate.lastIndexOf('/');
  const basename = lastSlash === -1 ? candidate : candidate.slice(lastSlash + 1);
  if (basename.includes(' ')) {
    // Unquoted `/opt/homebrew/bin/node index.js` or `/bin/sh build.sh` is an executable + arg
    if (!quoted && lastSlash > 0) {
      const parentPath = candidate.slice(0, lastSlash);
      const parentDir = parentPath.slice(parentPath.lastIndexOf('/') + 1);
      if (BINARY_DIRS.has(parentDir)) return false;
    }
    const baseWords = basename.split(' ');
    if (baseWords.length > 3 || !hasKnownExtensionStrict(basename)) return false;
    if (baseWords.some((w) => PROSE_STOP_WORDS.has(w.toLowerCase()))) return false;
  }

  for (let i = 1; i < words.length; i++) {
    const seg = words[i];
    if (!seg.includes('/') && !hasKnownExtensionStrict(seg) && PROSE_STOP_WORDS.has(seg.toLowerCase())) {
      return false;
    }
  }

  return isLikelyFile(candidate);
}

/**
 * Trim surrounding whitespace, truly paired outer wrappers (`"..."`, `(...)`, `[...]`, `{...}`),
 * trailing punctuation, and `:line[:col]` suffixes in a single fixed-point loop so combinations
 * like `(src/app.ts).`, `'"/a/b c.png",'`, and `( /a/b.ts )` all unwrap cleanly.
 */
function trimSpanBounds(text: string, rawStart: number, rawEnd: number): [number, number] | null {
  let s = rawStart;
  let e = rawEnd;

  let changed = true;
  while (changed && e > s) {
    changed = false;

    while (s < e && text[s] === ' ') {
      s++;
      changed = true;
    }
    while (e > s && text[e - 1] === ' ') {
      e--;
      changed = true;
    }

    if (e > s && outerPairMatches(text, s, e)) {
      s++;
      e--;
      changed = true;
      continue;
    }

    const slice = text.slice(s, e);
    const punct = TRAILING_PUNCT_RE.exec(slice);
    if (punct) {
      e -= punct[0].length;
      changed = true;
      continue;
    }

    const suffix = LINE_SUFFIX_RE.exec(slice);
    if (suffix) {
      e -= suffix[0].length;
      changed = true;
    }
  }

  return e > s ? [s, e] : null;
}

function isInsideUrlToken(text: string, idx: number): boolean {
  // Walk back to whitespace or outer quote/angle bracket (do NOT stop at `,`, `;`, `(`, `=`, `:`)
  let tokStart = idx;
  while (tokStart > 0 && !/[\s'"<>`]/.test(text[tokStart - 1])) {
    tokStart--;
  }
  const tokenPrefix = text.slice(tokStart, idx + 2);
  // Match `scheme://` at token start or after a wrapper/assignment (`url=https://`, `url:https://`, `(https://`)
  return /(?:^|[=(\[{:,])[a-zA-Z][a-zA-Z0-9+.\-]*:\/\//.test(tokenPrefix);
}

function isStyledRunAtTokenBoundaries(text: string, runStart: number, runEnd: number): boolean {
  if (runStart > 0 && !LEFT_BOUNDARY_RE.test(text[runStart - 1])) {
    return false;
  }
  if (runEnd < text.length) {
    const after = text[runEnd];
    if (after === '.') {
      // Period at end of sentence is a boundary, but `.ts` continuation is mid-token
      if (runEnd + 1 < text.length && /\w/.test(text[runEnd + 1])) return false;
    } else if (!RIGHT_BOUNDARY_RE.test(after)) {
      return false;
    }
  }
  return true;
}

/**
 * Peek upward from `startIdx` to determine whether consecutive `wholeLineStyled`
 * space-free rows belong to an inline-code span opened mid-line by an ancestor row
 * (`!wholeLineStyled`) in the same non-default style.
 */
function hasOpenedInlineSpanAbove(
  buffer: IBuffer,
  startIdx: number,
  style: string,
  expectedIndent: number,
  cols: number,
  nullCell: IBufferCell,
): boolean {
  let prevChecked = readRow(buffer, startIdx, nullCell);
  if (!prevChecked) return false;

  for (let r = startIdx - 1; r >= 0 && startIdx - r <= MAX_SPAN_LINES; r--) {
    const anc = readRow(buffer, r, nullCell);
    if (!anc || !anc.trimmed || anc.lastIsDefault || anc.lastStyle !== style) return false;
    if (anc.contentMargin !== expectedIndent) return false;
    if (!anc.wholeLineStyled) {
      // Found a partial-row inline-code opener; verify it actually joins to `prevChecked`
      return joinRelation(anc, prevChecked, cols) !== 'none';
    }
    // Intermediate wholeLineStyled rows must be space-free >= 40 cols without a completed filename
    const cleanTail = getTailToken(anc.trimmed).replace(LEADING_DELIM_RE, '');
    if (
      anc.trimmed.includes(' ') ||
      anc.endCol < 40 ||
      hasKnownExtension(cleanTail) ||
      hasPlausibleFileExtension(cleanTail) ||
      isKnownFilename(cleanTail)
    ) {
      return false;
    }
    prevChecked = anc;
  }
  return false;
}

export interface DetectedFileLink {
  range: ILink['range'];
  text: string;
}

/**
 * Pure, testable core: detect all file path links intersecting `bufferLineNumber` (1-based),
 * stitching paths that wrap across multiple terminal lines (both native soft wraps and
 * TUI hard/word wraps with indentation or spaces such as `Application Support`).
 */
export function detectFileLinks(
  buffer: IBuffer,
  bufferLineNumber: number,
  cols: number,
): DetectedFileLink[] {
  const targetRow = bufferLineNumber - 1;
  const nullCell = buffer.getNullCell();
  const center = readRow(buffer, targetRow, nullCell);
  if (!center || !center.trimmed) return [];

  // Walk upward to find the start of the wrapped group.
  const upRows: RowInfo[] = [];
  const upJoins: JoinKind[] = [];
  let cur = center;
  let charBudget = center.raw.length;

  for (let r = targetRow - 1; r >= 0 && upRows.length < MAX_SPAN_LINES && charBudget < MAX_SPAN_CHARS; r--) {
    const prev = readRow(buffer, r, nullCell);
    if (!prev) break;

    let expectedMargin: number | undefined;
    if (!cur.isWrapped && prev.indent === cur.indent + 1 && r > 0) {
      const prevPrev = readRow(buffer, r - 1, nullCell);
      if (
        prevPrev &&
        prevPrev.contentMargin === cur.indent &&
        prevPrev.endCol >= cols - 1 &&
        joinRelation(prevPrev, prev, cols) !== 'none'
      ) {
        expectedMargin = prevPrev.contentMargin;
      }
    }

    // If both `prev` and `cur` are whole-line styled in the same non-default style,
    // check whether an ancestor row above opened an inline-code span mid-line.
    let inOpenedInlineSpan = false;
    if (
      prev.wholeLineStyled &&
      cur.wholeLineStyled &&
      !prev.lastIsDefault &&
      prev.lastStyle === cur.firstStyle &&
      !prev.trimmed.includes(' ') &&
      prev.endCol >= 40
    ) {
      inOpenedInlineSpan = hasOpenedInlineSpanAbove(
        buffer,
        r,
        prev.lastStyle,
        expectedMargin ?? prev.contentMargin,
        cols,
        nullCell,
      );
    }

    const join = joinRelation(prev, cur, cols, { expectedMargin, inOpenedInlineSpan });
    if (join === 'none') break;
    upRows.push(prev);
    upJoins.push(join);
    cur = prev;
    charBudget += prev.raw.length;
  }
  upRows.reverse();
  upJoins.reverse();

  // The top row of the group establishes the true block margin and whether an
  // inline-code span was opened mid-line by a `!wholeLineStyled` row.
  const topRow = upRows.length > 0 ? upRows[0] : center;
  const blockMargin = topRow.contentMargin;
  const blockInlineSpanStyle =
    !topRow.wholeLineStyled && !topRow.lastIsDefault ? topRow.lastStyle : null;

  // Walk downward to find the end of the wrapped group
  const downRows: RowInfo[] = [];
  const downJoins: JoinKind[] = [];
  cur = center;
  charBudget = center.raw.length;

  for (let r = targetRow + 1; r < buffer.length && downRows.length < MAX_SPAN_LINES && charBudget < MAX_SPAN_CHARS; r++) {
    const next = readRow(buffer, r, nullCell);
    if (!next) break;
    const inOpenedInlineSpan =
      blockInlineSpanStyle !== null &&
      !cur.lastIsDefault &&
      cur.lastStyle === blockInlineSpanStyle;
    const join = joinRelation(cur, next, cols, {
      expectedMargin: blockMargin,
      inOpenedInlineSpan,
    });
    if (join === 'none') break;
    downRows.push(next);
    downJoins.push(join);
    cur = next;
    charBudget += next.raw.length;
  }

  const rows = [...upRows, center, ...downRows];
  const joins = [...upJoins, ...downJoins];
  const win = buildJoinedWindow(rows, joins);
  const { text } = win;

  const claimed: Array<[number, number]> = [];
  const results: DetectedFileLink[] = [];

  function isClaimed(start: number, end: number): boolean {
    for (const [cs, ce] of claimed) {
      if (start < ce && end > cs) return true;
    }
    return false;
  }

  function emitLink(start: number, end: number): void {
    if (start >= end || isClaimed(start, end)) return;
    const rawSlice = text.slice(start, end);
    const filePath = unescapePathSpaces(rawSlice);
    if (!filePath || !isLikelyFile(filePath)) return;

    const startY = win.charRow[start] + 1;
    const endY = win.charRow[end - 1] + 1;

    claimed.push([start, end]);

    // Only return links that intersect the requested line
    if (startY > bufferLineNumber || endY < bufferLineNumber) return;

    const startX = win.charCol[start] + 1;
    const endX = win.charCol[end - 1] + win.charWidth[end - 1];

    results.push({
      range: {
        start: { x: startX, y: startY },
        end: { x: endX, y: endY },
      },
      text: filePath,
    });
  }

  // Pass 1: Uniform non-default inline styled runs (e.g. Claude Code inline code spans)
  let runStart = 0;
  while (runStart < text.length) {
    if (win.charIsDefault[runStart]) {
      runStart++;
      continue;
    }
    const style = win.charStyle[runStart];
    let runEnd = runStart + 1;
    while (runEnd < text.length && !win.charIsDefault[runEnd] && win.charStyle[runEnd] === style) {
      runEnd++;
    }

    // Only accept runs sitting on token boundaries (never split multi-colored paths
    // like `fd`/`vitest` dim-dir + filename or `rg --color` match highlights)
    if (isStyledRunAtTokenBoundaries(text, runStart, runEnd)) {
      const bounds = trimSpanBounds(text, runStart, runEnd);
      if (bounds) {
        const [s, e] = bounds;
        let everyRowWholeStyled = true;
        for (let i = s; i < e; i++) {
          if (!win.charWholeLineStyled[i]) {
            everyRowWholeStyled = false;
            break;
          }
        }
        // Only treat color as a path delimiter when at least one row has a style
        // transition; whole-line colored logs/errors fall through to Pass 2 & Pass 3.
        if (!everyRowWholeStyled) {
          const candidate = unescapePathSpaces(text.slice(s, e));
          if (isSingleDelimitedPath(candidate, false)) {
            emitLink(s, e);
          }
        }
      }
    }

    runStart = runEnd;
  }

  // Pass 2: Explicitly quoted paths containing spaces (`"/Users/.../Application Support/..."`).
  // Scan each quote character in its own left-to-right pass so:
  // (a) every matched closing quote advances `i = closeIdx` and is never mis-paired as a new opener,
  // (b) apostrophes in contractions (`Don't`, `I've`) are skipped via `LEFT_BOUNDARY_RE`, and
  // (c) outer quotes of one kind (`"cannot open '/path/My Photo.png'"`) never shadow inner quotes
  //     of another kind.
  for (const quoteChar of ['"', "'", '`'] as const) {
    for (let i = 0; i < text.length; i++) {
      if (text[i] !== quoteChar) continue;
      if (i > 0 && !LEFT_BOUNDARY_RE.test(text[i - 1])) continue;

      let closeIdx = -1;
      for (let j = i + 1; j < text.length; j++) {
        if (text[j] === '\\' && quoteChar === '"') {
          j++;
          continue;
        }
        if (text[j] === quoteChar) {
          closeIdx = j;
          break;
        }
      }
      if (closeIdx === -1) break;

      const innerStart = i + 1;
      const innerEnd = closeIdx;
      i = closeIdx; // always advance past closing quote so it cannot re-open a fake pair

      if (innerEnd - innerStart < 3) continue;
      const inner = text.slice(innerStart, innerEnd);
      if (!inner.includes(' ') || isClaimed(innerStart, innerEnd)) continue;

      const bounds = trimSpanBounds(text, innerStart, innerEnd);
      if (!bounds) continue;
      const [s, e] = bounds;
      const candidate = unescapePathSpaces(text.slice(s, e));
      if (isSingleDelimitedPath(candidate, true)) {
        emitLink(s, e);
      }
    }
  }

  // Pass 3: Regex file path detection + unstyled TitleCase space-in-path continuation
  COMBINED_PATTERN.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = COMBINED_PATTERN.exec(text)) !== null) {
    const rawPath = match[1];
    if (!rawPath) continue;

    const startIndex = match.index + match[0].indexOf(rawPath);
    // Skip paths inside URLs (`https://...`, `http://localhost:3000/api/v1`, `s3://...`, `file://...`)
    if (rawPath.startsWith('//') || isInsideUrlToken(text, startIndex)) {
      continue;
    }

    let endIndex = startIndex + rawPath.length;
    if (isClaimed(startIndex, endIndex)) continue;

    // For unquoted absolute/home paths outside multi-arg shell commands (e.g. macOS
    // `/Users/me/Library/Application Support/com.aiterm.app/foo.png`), extend across
    // TitleCase single-space directory segments.
    if (isAbsoluteOrHomePath(rawPath) && !isInShellCommandSegment(text, startIndex)) {
      let currentPath = rawPath;
      while (
        !hasKnownExtensionStrict(currentPath) &&
        !hasPlausibleFileExtension(currentPath) &&
        !isKnownFilenameStrict(currentPath) &&
        !currentPath.endsWith('.')
      ) {
        const tailSeg = currentPath.slice(currentPath.lastIndexOf('/') + 1);
        if (!isTitleOrBrandSegment(tailSeg)) break;
        const rest = text.slice(endIndex);
        const cont = SPACE_CONTINUATION_RE.exec(rest);
        if (!cont) break;
        const nextEnd = endIndex + cont[0].length;
        if (isClaimed(endIndex, nextEnd)) break;
        endIndex = nextEnd;
        currentPath = text.slice(startIndex, endIndex);
      }
      if (COMBINED_PATTERN.lastIndex < endIndex) {
        COMBINED_PATTERN.lastIndex = endIndex;
      }
    }

    // Prose and LLM output routinely end a sentence right after a path
    // ("Saved to /opt/foo/bar.md."). Strip trailing dots so the link and its
    // underline stop at the real filename.
    while (endIndex > startIndex && text[endIndex - 1] === '.') {
      endIndex--;
    }
    if (endIndex <= startIndex) continue;

    emitLink(startIndex, endIndex);
  }

  return results;
}

/**
 * Creates a link provider that detects file paths in terminal output.
 * Registered once at terminal creation — the pre-compiled regex and bounded
 * multi-line lookaround are cheap enough to run on every hovered line.
 *
 * ls -l file linking is handled separately via OSC 8 hyperlinks
 * (the `l` shell function + xterm.js linkHandler).
 */
export function createFilePathLinkProvider(
  terminal: Terminal,
  onActivate: (path: string, event: MouseEvent) => void,
): { dispose: () => void } {
  const provider: ILinkProvider = {
    provideLinks(bufferLineNumber: number, callback: (links: ILink[] | undefined) => void) {
      const detected = detectFileLinks(terminal.buffer.active, bufferLineNumber, terminal.cols);
      if (detected.length === 0) {
        callback(undefined);
        return;
      }
      const links: ILink[] = detected.map(({ range, text }) => ({
        range,
        text,
        activate: (event: MouseEvent) => onActivate(text, event),
      }));
      callback(links);
    },
  };

  return terminal.registerLinkProvider(provider);
}
