/** Every setting in Preferences: its name, its description, and where it is.
 *
 *  This is the one source for both. The rows draw their label and hint from here by id
 *  (`PrefRow` and the controls built on it), and search reads the same list, so a setting can't
 *  be on screen under one name and found under another, and search never has to mount a page to
 *  know what is on it. A row's id is also its control's DOM id, and `data-setting` marks the
 *  element search jumps to.
 *
 *  To add a setting: an entry here, then a row with that id on its page. `npm run check` fails on
 *  an id that isn't here; `catalog.test.ts` fails on an entry no page draws, or one drawn on a
 *  different page.
 *
 *  Hints may use `code`, **strong**, {mod} and {alt} (rich.ts). `keywords` are the everyday words
 *  someone would type that the label and hint don't already contain. */
import { DESHITTIFY_GROUPS } from './deshittify';
import type { PageId } from './pages';

export type Platform = 'mac' | 'windows';

/** The preferences a `shown` or `on` test may read: the store's own getters. Types only, so this
 *  module stays loadable without the store. */
export type PrefsView = Readonly<
  Pick<
    (typeof import('$lib/stores/preferences.svelte'))['preferencesStore'],
    | 'restoreSession' | 'notificationMode' | 'notificationSound'
    | 'claudeCodeIde' | 'claudeCodeHooks' | 'codexIde' | 'codexHooks' | 'geminiIde' | 'geminiHooks'
    | 'mailinkEnabled' | 'overlordEnabled' | 'browserLinkEnabled' | 'mailEnabled'
    | 'fileTreeEnabled' | 'accountsEnabled'
  >
>;

export interface SettingEntry {
  page: PageId;
  /** The section it sits under on its page. */
  heading: string;
  label: string;
  hint?: string;
  keywords?: string;
  platform?: Platform;
  /** Shown only while another setting allows it: that setting's id, and the test. Search still
   *  finds it, says what to turn on, and jumps there. */
  behind?: { id: string; shown: (prefs: PrefsView) => boolean };
}

const PAGE_ENTRIES = {
  // ── General ────────────────────────────────────────────────────────────────
  'restore-session': {
    page: 'general', heading: 'Startup', label: 'Restore on relaunch',
    hint: 'Brings back folders and SSH sessions when maiTerm starts again.',
    keywords: 'session reopen launch startup resume',
  },
  'session-restore-mode': {
    page: 'general', heading: 'Startup', label: 'Restore scope',
    hint: '**All workspaces** starts and resumes every workspace’s active tab, so a crash, update or quit comes back as it was. **Last active only** restores one workspace and leaves the rest suspended until you open them. Reloading a window always reattaches to terminals that are still running.',
    behind: { id: 'restore-session', shown: (p) => p.restoreSession },
  },
  'auto-save': {
    page: 'general', heading: 'Startup', label: 'Auto-save interval',
    hint: 'How often maiTerm saves what is in your terminals, for the next launch.',
    keywords: 'autosave scrollback save state crash',
  },
  'app-version': {
    page: 'general', heading: 'Updates', label: 'Version',
    keywords: 'check for updates check now about upgrade release',
  },
  'auto-check-updates': {
    page: 'general', heading: 'Updates', label: 'Check on startup',
    hint: 'Looks for a new version when maiTerm launches, and tells you if there is one.',
    keywords: 'automatic updates upgrade',
  },
  'full-disk-access': {
    page: 'general', heading: 'Full Disk Access', label: 'Access to your files', platform: 'mac',
    hint: 'maiTerm and everything you run in it read and write files across your Mac. Without Full Disk Access, macOS asks again for each folder.',
    keywords: 'full disk access permissions privacy security system settings macos prompts',
  },

  // ── Appearance ─────────────────────────────────────────────────────────────
  'theme': {
    page: 'appearance', heading: 'Theme', label: 'Theme',
    keywords: 'colors colours dark light mode scheme custom tokyo night dracula solarized nord',
  },
  'theme-colors': {
    page: 'appearance', heading: 'Theme', label: 'Edit colors',
    hint: 'Changing a built-in theme makes a copy of it.',
    keywords: 'colours background accent palette ansi hex',
  },
  'ui-font-size': {
    page: 'appearance', heading: 'Interface', label: 'Interface font size',
    hint: 'Tabs, sidebar, panels and this window.',
    keywords: 'ui text bigger smaller zoom scale',
  },
  'font-family': {
    page: 'appearance', heading: 'Terminal text', label: 'Font family',
    keywords: 'terminal typeface menlo monaco sf mono jetbrains fira code consolas',
  },
  'font-size': {
    page: 'appearance', heading: 'Terminal text', label: 'Font size',
    keywords: 'terminal text bigger smaller zoom',
  },
  'cursor-style': {
    page: 'appearance', heading: 'Cursor', label: 'Cursor style',
    keywords: 'block underline bar caret',
  },
  'cursor-blink': {
    page: 'appearance', heading: 'Cursor', label: 'Cursor blink',
    keywords: 'blinking flashing caret',
  },

  // ── Terminal ───────────────────────────────────────────────────────────────
  'scrollback': {
    page: 'terminal', heading: 'Scrollback', label: 'Scrollback limit',
    hint: 'How many lines each terminal keeps.',
    keywords: 'history buffer memory unlimited lines',
  },
  'composer-default-open': {
    page: 'terminal', heading: 'Composer', label: 'Open the composer by default',
    hint: 'Shows the multi-line input dock at the bottom of terminal tabs. Tabs where you’ve toggled it keep their own state.',
    keywords: 'dock input box multiline prompt',
  },
  'terminal-renderer': {
    page: 'terminal', heading: 'Rendering', label: 'Renderer',
    hint: '**DOM** avoids the red stripes and smeared input that the GPU-accelerated **Canvas** renderer leaves on this terminal. Canvas is kept for comparison. Applies at once to visible terminals.',
    keywords: 'gpu canvas dom performance ghosting artifacts glitches',
  },
  'windows-shell': {
    page: 'terminal', heading: 'Shell', label: 'Default shell', platform: 'windows',
    hint: 'Used for new terminal tabs.',
    keywords: 'powershell cmd git bash wsl',
  },
  'claude-setup': {
    page: 'terminal', heading: 'Shell', label: 'Claude setup', platform: 'windows',
    hint: 'Checks Git for Windows, Claude Code and PATH, and fixes what’s missing.',
    keywords: 'install git bash path wizard',
  },
  'shell-title': {
    page: 'terminal', heading: 'Shell integration', label: 'Auto-set tab title',
    hint: 'Puts `user@host:path` in the tab’s title on each prompt. New terminals only.',
    keywords: 'name rename folder',
  },
  'shell-integration': {
    page: 'terminal', heading: 'Shell integration', label: 'Command tracking',
    hint: 'Detects when a command starts and finishes, and how it ended. Powers the completion marks on inactive tabs and spots dropped SSH sessions. New terminals only.',
    keywords: 'exit status osc 133 indicator done',
  },
  'file-link-action': {
    page: 'terminal', heading: 'File links', label: 'Click behavior',
    hint: 'What a click does on file paths in terminal output, and on links from the `l` command.',
    keywords: 'open path cmd ctrl option alt click links behaviour editor',
  },
  'prompt-patterns': {
    page: 'terminal', heading: 'Prompt patterns', label: 'Remote prompts',
    hint: 'How maiTerm reads the remote folder from a prompt, so splitting an SSH pane opens in the same place. `\\h` is the host, `\\u` the user, `\\d` the folder, and `\\p` the prompt character (`$ # % >`).',
    keywords: 'ssh directory detect split regex ps1',
  },

  // ── Tabs & workspaces ──────────────────────────────────────────────────────
  'tab-button-style': {
    page: 'tabs', heading: 'Tab bar', label: 'Tab buttons',
    hint: 'When to show a tab’s close, archive and duplicate buttons.',
    keywords: 'hover always never hide',
  },
  'group-active-tabs': {
    page: 'tabs', heading: 'Tab bar', label: 'Group active tabs first',
    hint: 'Shows tabs that aren’t suspended at the front of the tab bar. Your own order is kept.',
    keywords: 'sort suspended order',
  },
  'drag-to-split': {
    page: 'tabs', heading: 'Tab bar', label: 'Drag to split',
    hint: 'Dropping a tab near a pane’s edge splits that pane. Off by default: the top edge sits right under the tab bar, so a few pixels of drift while clicking a tab can split the pane. You can always split from a tab’s right-click menu or with {mod}+D.',
    keywords: 'pane drop mouse',
  },
  'show-tab-count': {
    page: 'tabs', heading: 'Sidebar', label: 'Show tab count',
    hint: 'The number of tabs after each workspace’s name.',
    keywords: 'number badge',
  },
  'workspace-sort': {
    page: 'tabs', heading: 'Sidebar', label: 'Workspace order',
    keywords: 'sort alphabetical recent activity drag drop',
  },
  'auto-suspend': {
    page: 'tabs', heading: 'Suspending', label: 'Auto-suspend inactive workspaces',
    hint: 'Suspends a workspace you haven’t visited for this long: its terminals are saved and stopped, which frees memory. Click it in the sidebar to resume. The workspace you’re in is never suspended.',
    keywords: 'sleep idle memory resources minutes kill',
  },
  'clone-cwd': {
    page: 'tabs', heading: 'Duplicating', label: 'Folder',
    keywords: 'clone copy split working directory cwd duplicate',
  },
  'clone-scrollback': {
    page: 'tabs', heading: 'Duplicating', label: 'Scrollback',
    keywords: 'clone copy split buffer history duplicate',
  },
  'clone-ssh': {
    page: 'tabs', heading: 'Duplicating', label: 'SSH session',
    keywords: 'clone copy split remote reconnect duplicate',
  },
  'clone-history': {
    page: 'tabs', heading: 'Duplicating', label: 'Shell history',
    keywords: 'clone copy split commands duplicate',
  },
  'clone-notes': {
    page: 'tabs', heading: 'Duplicating', label: 'Notes',
    keywords: 'clone copy split duplicate',
  },
  'clone-auto-resume': {
    page: 'tabs', heading: 'Duplicating', label: 'Auto-resume',
    keywords: 'clone copy split command duplicate',
  },
  'clone-variables': {
    page: 'tabs', heading: 'Duplicating', label: 'Trigger variables',
    keywords: 'clone copy split duplicate',
  },
  'number-duplicated-tabs': {
    page: 'tabs', heading: 'Duplicating', label: 'Number duplicated tabs',
    hint: 'Puts a number in front of the copy’s name, like “2 My tab”.',
    keywords: 'autonumber index name',
  },

  // ── Files ──────────────────────────────────────────────────────────────────
  'ft-enabled': {
    page: 'files', heading: 'Files column', label: 'Enable Files',
    hint: 'A project tree beside the terminals. Open it with {mod}+Shift+B or the folder button at the top of the sidebar.',
    keywords: 'file tree explorer browser sidebar folder',
  },
  'ft-follow': {
    page: 'files', heading: 'Files column', label: 'Follow the active tab',
    hint: 'Shows the folder of the terminal tab in front. Off: the folder stays until you pick another.',
    keywords: 'root project pin',
  },
  'ft-reveal': {
    page: 'files', heading: 'Files column', label: 'Reveal the active file',
    hint: 'When an editor tab is in front, opens the folders down to its file.',
    keywords: 'auto reveal locate',
  },
  'ft-preview': {
    page: 'files', heading: 'Files column', label: 'Preview tabs',
    hint: 'A single click opens a file in an italic preview tab that the next click reuses. Edit it or double-click to keep it.',
    keywords: 'single click temporary italic',
  },
  'ft-hidden': {
    page: 'files', heading: 'What’s shown', label: 'Show hidden files',
    hint: 'Dotfiles, and files the system marks hidden.',
    keywords: 'dot files invisible',
  },
  'ft-ignored': {
    page: 'files', heading: 'What’s shown', label: 'Show ignored files',
    hint: 'Files your .gitignore excludes, dimmed.',
    keywords: 'gitignore node_modules',
  },
  'ft-git': {
    page: 'files', heading: 'What’s shown', label: 'Git status',
    hint: 'Colors changed files and their folders, and shows the branch and the Changed view. Runs `git status` when files change.',
    keywords: 'modified branch decorations colours',
  },
  'ft-baselines': {
    page: 'files', heading: 'What’s shown', label: 'Turn baselines',
    hint: 'Before an agent first edits a file in a turn, keeps what the file held, for Compare with Turn Start or Session Start. Local files only, up to 2 MB each, kept in memory.',
    keywords: 'diff compare before agent changes',
  },
  'ft-exclude': {
    page: 'files', heading: 'What’s shown', label: 'Always hide',
    hint: 'One gitignore pattern per line, for example `*.log` or `build/`. .git, .DS_Store and Thumbs.db are always hidden.',
    keywords: 'exclude ignore pattern filter',
  },
  'ft-density': {
    page: 'files', heading: 'Look and keys', label: 'Row density',
    keywords: 'compact comfortable spacing height',
  },
  'ft-icons': {
    page: 'files', heading: 'Look and keys', label: 'Icons',
    keywords: 'color colour monochrome file',
  },
  'ft-sticky': {
    page: 'files', heading: 'Look and keys', label: 'Sticky folders',
    hint: 'How many parent folders stay pinned at the top while you scroll. 0 turns it off.',
    keywords: 'pinned scroll header',
  },
  'ft-vim': {
    page: 'files', heading: 'Look and keys', label: 'Vim keys',
    hint: 'j k h l, gg G, o, y and Y to copy paths, a to add to the followed tab. Typing a name to find it then needs a leading \'.',
    keywords: 'keyboard shortcuts navigation',
  },

  // ── Notes ──────────────────────────────────────────────────────────────────
  'notes-font-family': {
    page: 'notes', heading: 'Text', label: 'Font family',
    hint: 'For reading a note. While you edit one, it uses the terminal’s font and size.',
    keywords: 'notes typeface',
  },
  'notes-font-size': {
    page: 'notes', heading: 'Text', label: 'Font size',
    hint: 'For reading a note, too.',
    keywords: 'notes text bigger smaller',
  },
  'notes-word-wrap': {
    page: 'notes', heading: 'Text', label: 'Word wrap',
    keywords: 'notes long lines',
  },
  'migrate-tab-notes': {
    page: 'notes', heading: 'Closing a tab', label: 'Move its notes to the workspace',
    hint: 'Keeps a closed tab’s notes as workspace notes. Closing a whole pane doesn’t: its tabs’ notes go with it.',
    keywords: 'migrate tab notes keep delete lose',
  },

  // ── Notifications ──────────────────────────────────────────────────────────
  'notification-mode': {
    page: 'notifications', heading: 'Delivery', label: 'Where notifications show',
    hint: '**Auto** shows a toast in the window you’re in, and a system notification when maiTerm isn’t in front.',
    keywords: 'notification mode toast native system disable mute off banner',
  },
  'notify-duration': {
    page: 'notifications', heading: 'Delivery', label: 'Finished commands',
    hint: 'Tells you a command is done only if it ran longer than this.',
    keywords: 'command threshold completion minimum duration seconds long running',
    behind: { id: 'notification-mode', shown: (p) => p.notificationMode !== 'disabled' },
  },
  'notification-sound': {
    page: 'notifications', heading: 'Sound', label: 'Sound',
    keywords: 'audio chime beep bell silent alert',
    behind: { id: 'notification-mode', shown: (p) => p.notificationMode !== 'disabled' },
  },
  'notification-volume': {
    page: 'notifications', heading: 'Sound', label: 'Volume',
    keywords: 'sound louder quieter audio',
    behind: {
      id: 'notification-sound',
      shown: (p) => p.notificationMode !== 'disabled' && p.notificationSound !== 'none',
    },
  },
  'toast-duration': {
    page: 'notifications', heading: 'Toasts', label: 'Show for',
    keywords: 'toast display duration seconds time dismiss',
    behind: { id: 'notification-mode', shown: (p) => toastsShown(p) },
  },
  'toast-font-size': {
    page: 'notifications', heading: 'Toasts', label: 'Font size',
    keywords: 'toast text bigger smaller',
    behind: { id: 'notification-mode', shown: (p) => toastsShown(p) },
  },
  'toast-width': {
    page: 'notifications', heading: 'Toasts', label: 'Widest',
    keywords: 'toast max width size',
    behind: { id: 'notification-mode', shown: (p) => toastsShown(p) },
  },

  // ── Backup ─────────────────────────────────────────────────────────────────
  'backup-export': {
    page: 'backup', heading: 'Back up now', label: 'Export or import',
    hint: 'Saves every workspace, tab, preference, trigger and note to one file. Importing shows what’s in a file first, and lets you pick workspaces and choose to overwrite or merge.',
    keywords: 'state restore save load json transfer move computer manual',
  },
  'backup-dir': {
    page: 'backup', heading: 'Scheduled backups', label: 'Folder',
    keywords: 'backup directory location where automatic',
  },
  'backup-interval': {
    page: 'backup', heading: 'Scheduled backups', label: 'How often',
    hint: 'Choose a folder first.',
    keywords: 'backup interval schedule hourly daily weekly monthly automatic',
  },
  'backup-trim': {
    page: 'backup', heading: 'Scheduled backups', label: 'Delete old backups',
    hint: 'After each scheduled backup, deletes every maiTerm backup in that folder older than the age you pick, including ones you exported there yourself under the suggested name.',
    keywords: 'trim prune cleanup age retention',
  },
  'backup-exclude-scrollback': {
    page: 'backup', heading: 'What’s included', label: 'Leave out scrollback',
    hint: 'Backups without terminal history are much smaller. Applies to exports and scheduled backups.',
    keywords: 'exclude size buffer',
  },

  // ── AI Agents ──────────────────────────────────────────────────────────────
  'claude-code-ide': {
    page: 'claude_code', heading: 'Claude Code', label: 'Connect Claude Code',
    hint: 'Starts a local server Claude Code talks to, so it can open files, show diffs and use maiTerm’s tools.',
    keywords: 'ide integration enable mcp websocket anthropic',
  },
  'claude-code-hooks': {
    page: 'claude_code', heading: 'Claude Code', label: 'Report what it’s doing',
    hint: 'Adds lifecycle hooks, so tabs show when Claude is working, idle or waiting for permission. Needs a restart.',
    keywords: 'hooks integration indicator status active idle',
    behind: { id: 'claude-code-ide', shown: (p) => p.claudeCodeIde },
  },
  'claude-code-auto-resume': {
    page: 'claude_code', heading: 'Claude Code', label: 'Resume its session',
    hint: 'Remembers each tab’s session and sets up auto-resume for it.',
    keywords: 'auto-resume hooks session id restart continue',
    behind: { id: 'claude-code-hooks', shown: (p) => p.claudeCodeIde && p.claudeCodeHooks },
  },
  'claude-code-ide-ssh': {
    page: 'claude_code', heading: 'Claude Code', label: 'Connect over SSH too',
    hint: 'Opens a reverse tunnel inside your SSH connection, so Claude Code on the server reaches maiTerm’s tools here. On the server it adds maiTerm’s entries to `~/.claude.json` and `~/.claude/settings.json` (its hooks), its skills to `~/.claude/skills`, connection files to `~/.claude/ide` and `~/.aiterm`, and helper scripts to `~/.maiterm`.',
    keywords: 'remote bridge tunnel mcp ide integration server',
    behind: { id: 'claude-code-ide', shown: (p) => p.claudeCodeIde },
  },
  'codex-ide': {
    page: 'claude_code', heading: 'Codex', label: 'Connect Codex',
    hint: 'Starts a local server OpenAI Codex talks to. maiTerm writes its entry to `$CODEX_HOME/config.toml`, which is `~/.codex/config.toml` unless you’ve moved it.',
    keywords: 'ide integration enable mcp openai',
  },
  'codex-hooks': {
    page: 'claude_code', heading: 'Codex', label: 'Report what it’s doing',
    hint: 'Adds lifecycle hooks, so tabs show when Codex is working, idle or waiting for permission. Needs a restart.',
    keywords: 'codex hooks integration indicator status active idle',
    behind: { id: 'codex-ide', shown: (p) => p.codexIde },
  },
  'codex-auto-resume': {
    page: 'claude_code', heading: 'Codex', label: 'Resume its session',
    hint: 'Remembers each tab’s session and sets up auto-resume for it.',
    keywords: 'codex auto-resume hooks session id restart continue',
    behind: { id: 'codex-hooks', shown: (p) => p.codexIde && p.codexHooks },
  },
  'codex-hooks-bypass-trust': {
    page: 'claude_code', heading: 'Codex', label: 'Skip the hook-trust prompt',
    hint: 'Codex asks you to trust hooks once, with `/hooks`, before they run. On: in sessions maiTerm resumes or forks, **every** enabled Codex hook runs without that check, not only maiTerm’s. Advanced.',
    keywords: 'codex bypass approval confirmation',
    behind: { id: 'codex-hooks', shown: (p) => p.codexIde && p.codexHooks },
  },
  'codex-ide-ssh': {
    page: 'claude_code', heading: 'Codex', label: 'Connect over SSH too',
    hint: 'Opens a reverse tunnel inside your SSH connection, so Codex on the server reaches maiTerm’s tools here. On the server it adds maiTerm’s entry to `~/.codex/config.toml`, its hooks, skill and prompt to the `~/.codex` folder, and helper scripts to `~/.maiterm`.',
    keywords: 'codex remote bridge tunnel mcp server',
    behind: { id: 'codex-ide', shown: (p) => p.codexIde },
  },
  'gemini-ide': {
    page: 'claude_code', heading: 'Antigravity', label: 'Connect Antigravity',
    hint: 'Adds maiTerm to `~/.gemini/config/mcp_config.json`, allows `mcp(maiterm/*)` in `~/.gemini/antigravity-cli/settings.json`, and installs the maiTerm plugin in `~/.gemini/config/plugins/maiterm/`.',
    keywords: 'agy gemini google ide integration enable mcp',
  },
  'gemini-hooks': {
    page: 'claude_code', heading: 'Antigravity', label: 'Report what it’s doing',
    hint: 'Adds lifecycle hooks to the plugin, so tabs show when `agy` is working or idle.',
    keywords: 'antigravity gemini hooks integration indicator status active idle',
    behind: { id: 'gemini-ide', shown: (p) => p.geminiIde },
  },
  'gemini-auto-resume': {
    page: 'claude_code', heading: 'Antigravity', label: 'Resume its session',
    hint: 'Remembers each tab’s conversation and sets up `agy --conversation` for it.',
    keywords: 'antigravity gemini auto-resume hooks session id restart continue',
    behind: { id: 'gemini-hooks', shown: (p) => p.geminiIde && p.geminiHooks },
  },
  'gemini-ide-ssh': {
    page: 'claude_code', heading: 'Antigravity', label: 'Connect over SSH too',
    hint: 'Installs the maiTerm plugin, a small Python bridge and `mcp_config.json` on SSH hosts that have `agy`, so Antigravity there reaches maiTerm’s tools here.',
    keywords: 'antigravity gemini remote bridge tunnel mcp server',
    behind: { id: 'gemini-ide', shown: (p) => p.geminiIde },
  },

  // ── Accounts ───────────────────────────────────────────────────────────────
  'accounts-enabled': {
    page: 'accounts', heading: 'Logins', label: 'Manage agent logins',
    hint: 'Hold more than one agent login and choose which one new tabs start under.',
    keywords: 'account switch claude codex sign in login organization token multiple work personal',
  },

  // ── Agent Defaults ─────────────────────────────────────────────────────────
  'ad-enabled': {
    page: 'agent_defaults', heading: 'How it works', label: 'maiTerm sets the ticked settings',
    keywords: 'agent defaults ssh hosts every machine',
  },
  'ad-claude-advisor': {
    page: 'agent_defaults', heading: 'Claude Code', label: 'Advisor',
    hint: 'A stronger model Claude consults before and after substantial work. It must be at least as capable as the model it advises, or Claude skips it. Hive workers consult it too while a Hive’s Workers’ advisor is “As in my Claude settings”, so its cost and time are multiplied by the number of workers. Some advisor models bill to usage credits. An agent already running picks it up when it restarts.',
    keywords: 'claude second opinion reviewer fable opus',
  },
  'ad-claude-model': {
    page: 'agent_defaults', heading: 'Claude Code', label: 'Default model',
    keywords: 'claude opus sonnet haiku fable',
  },
  'ad-claude-effort': {
    page: 'agent_defaults', heading: 'Claude Code', label: 'Effort',
    hint: 'Claude keeps effort per model, so each model has its own.',
    keywords: 'claude thinking reasoning low medium high xhigh',
  },
  'ad-claude-compact': {
    page: 'agent_defaults', heading: 'Claude Code', label: 'Compaction window',
    hint: 'How big a chat may grow before Claude compacts it itself. Unset, Claude compacts a 1M-context model near 400k. maiTerm sets the whole window once on this machine where nothing is set, so the Overlord’s checkpoints decide when to compact. With a smaller window the Overlord checkpoints earlier to match.',
    keywords: 'claude context autocompact tokens 1m 200k',
  },
  'ad-claude-retention': {
    page: 'agent_defaults', heading: 'Claude Code', label: 'Keep transcripts (days)',
    hint: 'Claude deletes chats older than this when a session starts: 30 days unless set. Resume, maiLink and the Loom read them. maiTerm sets 500 once on this machine where nothing is set. Empty for Claude’s default. Ticked and empty, every host falls back to 30 days and deletes its older chats.',
    keywords: 'claude retention history delete chats cleanup sessions',
  },
  'ad-codex-model': {
    page: 'agent_defaults', heading: 'Codex', label: 'Default model',
    hint: 'A Codex model name, as `codex --model` takes it. Empty for Codex’s default.',
    keywords: 'codex gpt openai',
  },
  'ad-codex-effort': {
    page: 'agent_defaults', heading: 'Codex', label: 'Reasoning effort',
    keywords: 'codex thinking low medium high',
  },
  'ad-codex-reviewer': {
    page: 'agent_defaults', heading: 'Codex', label: 'Approvals reviewer',
    hint: 'Who answers Codex’s approval requests.',
    keywords: 'codex permission approve auto',
  },
  'ad-codex-screen': {
    page: 'agent_defaults', heading: 'Codex', label: 'Screen',
    hint: 'Scrollback runs Codex inline, so its conversation stays in the terminal’s own history; Fullscreen (Codex’s default) takes over the whole screen.',
    keywords: 'codex fullscreen alternate tui inline',
  },
  'ad-agy-mode': {
    page: 'agent_defaults', heading: 'Antigravity', label: 'Agent mode',
    hint: '“Default” is Antigravity’s own Default mode, saved as a choice.',
    keywords: 'antigravity agy plan accept edits',
  },
  'ad-agy-thinking': {
    page: 'agent_defaults', heading: 'Antigravity', label: 'Thinking',
    keywords: 'antigravity agy show reasoning',
  },
  'ad-agy-queued': {
    page: 'agent_defaults', heading: 'Antigravity', label: 'Messages sent while it works',
    keywords: 'antigravity agy queue queued interrupt',
  },

  // ── Overlord ───────────────────────────────────────────────────────────────
  'overlord-enabled': {
    page: 'overlord', heading: 'Supervisor', label: 'Enable Overlord',
    hint: 'Runs the supervisor in every window and adds the ♔ row to the sidebar. While this is off nothing is watched and nothing is typed into any tab.',
    keywords: 'watch agents automation',
  },
  'overlord-propose': {
    page: 'overlord', heading: 'Supervisor', label: 'Ask before every directive',
    hint: 'Rules land on the Overlord board as proposals you click to send, instead of typing into tabs on their own. Recommended until you trust the ruleset.',
    keywords: 'propose mode proposals confirm approve',
  },
  'overlord-answers': {
    page: 'overlord', heading: 'Answering for you', label: 'Overlord agent answers escalations',
    hint: 'Tabs bring their decisions to the Overlord agent instead of asking you, and it answers them from the playbook below, asking you only when the playbook doesn’t cover a consequential call. While this is off, tabs ask you directly and the agent never repeats their questions.',
    keywords: 'decisions questions autonomous unattended',
  },
  'overlord-playbook': {
    page: 'overlord', heading: 'Answering for you', label: 'Overlord playbook',
    hint: 'Your standing answers, one per line: what the agent may decide for you, and how.',
    keywords: 'instructions policy permissions auto approve',
    behind: { id: 'overlord-enabled', shown: (p) => p.overlordEnabled },
  },
  'overlord-follow-ups': {
    page: 'overlord', heading: 'Follow-ups', label: 'Enable follow-ups',
    hint: 'Agents can schedule a prompt back to themselves — at a time, when a service comes up or a task finishes, or when a check they wrote passes (it runs only once you approve it) — so they pick work up later without you. While this is off, agents aren’t told the feature exists.',
    keywords: 'schedule remind later timer wake',
  },
  'overlord-follow-ups-resume': {
    page: 'overlord', heading: 'Follow-ups', label: 'Restart the agent for a follow-up',
    hint: 'When a follow-up comes due and its tab’s agent has exited, types the agent’s own resume command at the shell prompt, then delivers. This starts a session, and uses your plan, while you’re away. Off: the follow-up waits until you start the agent.',
    keywords: 'relaunch exited',
  },
  'overlord-follow-ups-scripts': {
    page: 'overlord', heading: 'Follow-ups', label: 'Run watch scripts without asking',
    hint: 'An agent can wait on a condition by writing a script that maiTerm runs on a schedule. It runs later, as you, outside the agent’s own permission checks, so each new script asks you first. On: they run without asking. Only for agents you already let run commands unattended.',
    keywords: 'approve unattended approval script',
  },
  'overlord-restart-resume': {
    page: 'overlord', heading: 'Quitting and updating', label: 'Resume working agents after a restart',
    hint: 'When maiTerm quits, updates or is redeployed while agents are working, each one is told to carry on once maiTerm is back, a few at a time. That includes an agent whose turn was over but still had a subagent or a background command running.',
    keywords: 'quit continue relaunch deploy carry on',
  },
  'overlord-restart-ask': {
    page: 'overlord', heading: 'Quitting and updating', label: 'Ask to resume agents on quit',
    hint: 'Quitting from the menu or with the keyboard asks first, when an agent is working. Quitting from the Dock, an update and a deploy never ask: they always resume.',
    keywords: 'confirm exit close warning',
  },
  'overlord-rules': {
    page: 'overlord', heading: 'Rules', label: 'What it does, and when',
    hint: 'Each rule is something the Overlord watches for, and what it types when it happens.',
    keywords: 'overlord rules ruleset rule checkpoint compact commit idle new restore defaults',
  },

  // ── Hive ───────────────────────────────────────────────────────────────────
  'hive-def-media': {
    page: 'hive', heading: 'Tools', label: 'Media tools on this computer',
    keywords: 'image video audio generation fal elevenlabs higgsfield setup',
  },
  'hive-def-tools': {
    page: 'hive', heading: 'Tools', label: 'Tools',
    hint: 'Ticked tools start ticked in the wizard. A tool this computer doesn’t have is skipped there.',
    keywords: 'mcp skills ffmpeg blender comfyui',
  },
  'hive-def-models': {
    page: 'hive', heading: 'Crew', label: 'Models',
    keywords: 'queen worker effort opus sonnet haiku',
  },
  'hive-def-cap': {
    page: 'hive', heading: 'Crew', label: 'Workers at once',
    hint: 'At most this many workers run at a time. Leave it empty for maiTerm’s own default.',
    keywords: 'limit parallel cap maximum',
  },
  'hive-def-budget': {
    page: 'hive', heading: 'Crew', label: 'Budget for paid generation',
    hint: 'Dollars a Hive may spend on paid generation.',
    keywords: 'money cost spend dollars limit',
  },
  'hive-def-access': {
    page: 'hive', heading: 'Who approves', label: 'Workers’ access',
    hint: 'Who approves the queen giving workers a website, a local database or a tool. Queen means she grants it the moment a worker needs it, so a Hive doesn’t stall waiting for you; you’re told each time.',
    keywords: 'permission approval network sandbox',
  },
  'hive-def-settings': {
    page: 'hive', heading: 'Who approves', label: 'Other settings changes',
    hint: 'Who approves the queen changing anything else: workers at once, models, setup, push after land and the rest. Raising the budget, switching push after land on and changing these two always come to you.',
    keywords: 'permission approval',
  },
  'hive-def-push': {
    page: 'hive', heading: 'Work', label: 'Push after each land',
    hint: 'Each land to Base also pushes that repo’s Base. Only for Hives that land straight into Base.',
    keywords: 'git merge remote',
  },
  'hive-def-phone': {
    page: 'hive', heading: 'Work', label: 'Chats in maiLink',
    hint: 'Which of a Hive’s agents are chats in maiLink.',
    keywords: 'phone mobile queen',
  },
  'hive-def-rules': {
    page: 'hive', heading: 'Work', label: 'Rules for every agent',
    hint: 'Prefilled in the wizard. Every worker gets these too, so keep them short.',
    keywords: 'instructions prompt',
  },

  // ── Tasks & mesh ───────────────────────────────────────────────────────────
  'tasks-enabled': {
    page: 'tasks', heading: 'Tasks', label: 'Track agent tasks in maiTerm',
    hint: 'Gives every agent tab tools to record what it’s working on, and asks it to use them instead of its own todo list, so you can see the work in the tasks panel ({mod}+Shift+E) and on the Overlord board. Off removes both the tools and the instruction.',
    keywords: 'todo board tracking',
  },
  'stack-enabled': {
    page: 'tasks', heading: 'Workspace stack', label: 'Let agents see and control services',
    hint: 'A workspace can run its project’s services (a dev server, an API, a database) in tabs maiTerm owns, shown under it in the sidebar. On: every agent tab is told what runs there, and can read a service’s log, start, stop or restart it, and report its port. Off: the services stay yours to run from the sidebar.',
    keywords: 'dev server process logs port start stop restart',
  },
  'mesh-soft-cap': {
    page: 'tasks', heading: 'Mesh limits', label: 'Pause a topic after',
    keywords: 'soft turn cap mesh workspace loop ping-pong turns limit',
  },
  'mesh-hard-cap': {
    page: 'tasks', heading: 'Mesh limits', label: 'Stop a topic for good after',
    keywords: 'hard turn ceiling mesh workspace loop turns limit maximum',
  },
  'mesh-ttl': {
    page: 'tasks', heading: 'Mesh limits', label: 'Pause a topic by age',
    keywords: 'topic time limit minutes mesh workspace ttl',
  },

  // ── Triggers ───────────────────────────────────────────────────────────────
  'triggers-list': {
    page: 'triggers', heading: 'Your triggers', label: 'React to terminal output',
    hint: 'A trigger watches for a pattern, then notifies you, sends a command, marks the tab or sets up auto-resume. Each has a cooldown, so it can’t fire in a rapid loop.',
    keywords: 'regex match action capture variable notify command add new automation',
  },

  // ── maiLink ────────────────────────────────────────────────────────────────
  'mailink-enabled': {
    page: 'mailink', heading: 'Phone and tablet', label: 'Enable the maiLink bridge',
    hint: 'maiLink is the phone and tablet app for answering and driving your agents, over your own network or a WireGuard tunnel, with no cloud in the data path. This starts the bridge your paired devices connect to; no device can connect until you pair it.',
    keywords: 'mobile companion ios android iphone ipad app lan remote',
  },
  'mailink-devices': {
    page: 'mailink', heading: 'Paired devices', label: 'Pair a phone or tablet',
    hint: 'Pairing shows a one-time QR code for the maiLink app. It expires in two minutes and works once. Revoke a device to stop it connecting and ringing.',
    keywords: 'pair qr code phone revoke unpair rename tablet',
    behind: { id: 'mailink-enabled', shown: (p) => p.mailinkEnabled },
  },
  'mailink-expose-all': {
    page: 'mailink', heading: 'Which tabs', label: 'Make all tabs available',
    hint: 'Every agent tab is in maiLink, except ones you mark “Make unavailable in maiLink” from the tab’s right-click menu. Off: only tabs or workspaces you mark “Make available in maiLink”. Plain shells are never shown, and a tab whose agent stopped stays, so you can resume it from your phone.',
    keywords: 'expose hide visibility opt-in availability',
    behind: { id: 'mailink-enabled', shown: (p) => p.mailinkEnabled },
  },
  'mailink-relay-url': {
    page: 'mailink', heading: 'Doorbell', label: 'Custom relay URL',
    hint: 'When a chat needs you or an agent finishes, and no device is connected, maiTerm sends your devices a wake through a relay: the workspace and tab names, what kind it is, and which computer it came from, never terminal content. Leave this empty to use the built-in relay. Only set it if you host your own; no secret is needed.',
    keywords: 'push notification server self-host advanced',
    behind: { id: 'mailink-enabled', shown: (p) => p.mailinkEnabled },
  },

  // ── Chrome extension ───────────────────────────────────────────────────────
  'browser-link-enabled': {
    page: 'browser', heading: 'Browser link', label: 'Let agents use linked browser tabs',
    hint: 'Gives agents the browser tools and lets the extension find maiTerm. Only you link a tab.',
    keywords: 'chrome diagnose drive console network screenshot devtools enable',
  },
  'browser-link-install': {
    page: 'browser', heading: 'Install', label: 'Install the extension',
    keywords: 'chrome web store unpacked developer mode add',
    behind: { id: 'browser-link-enabled', shown: (p) => p.browserLinkEnabled },
  },
  'browser-link-tabs': {
    page: 'browser', heading: 'In use', label: 'Connected browsers and linked tabs',
    keywords: 'chrome unlink disconnect status',
    behind: { id: 'browser-link-enabled', shown: (p) => p.browserLinkEnabled },
  },

  // ── MCP servers ────────────────────────────────────────────────────────────
  'mcp-servers': {
    page: 'mcp', heading: 'Servers', label: 'MCP servers',
    hint: 'Sign in to a server once in maiTerm and every agent can use it.',
    keywords: 'add server url oauth token remote tools connector sign in',
  },

  // ── Mail ───────────────────────────────────────────────────────────────────
  'mail-enabled': {
    page: 'mail', heading: 'Apple Mail', label: 'Let agents read Apple Mail', platform: 'mac',
    hint: 'Only the accounts you tick below. Hive workers never get it.',
    keywords: 'email inbox messages search',
  },
  'mail-accounts': {
    page: 'mail', heading: 'Accounts', label: 'Accounts agents may read', platform: 'mac',
    keywords: 'email inbox mailbox gmail icloud',
    behind: { id: 'mail-enabled', shown: (p) => p.mailEnabled },
  },

  // ── Integrations ───────────────────────────────────────────────────────────
  'comms-provider': {
    page: 'integrations', heading: 'Chat server', label: 'Provider',
    keywords: 'mattermost slack platform',
  },
  'comms-server-url': {
    page: 'integrations', heading: 'Chat server', label: 'Server URL',
    hint: 'The address of your Mattermost server.',
    keywords: 'host base',
  },
  'comms-bot-token': {
    page: 'integrations', heading: 'Chat server', label: 'Bot token',
    hint: 'From a Mattermost bot account (System Console → Integrations → Bot Accounts). Stored on this computer and never shown to agents. The bot must be a member of any channel it should read or post in.',
    keywords: 'password secret access key test connection',
  },
  'comms-authorized': {
    page: 'integrations', heading: 'Who it listens to', label: 'Authorized usernames',
    hint: 'An agent working a thread acts only on messages that **@mention the bot**, and for most people only investigates and replies: anything destructive or bigger than the request is confirmed with you first. Usernames listed here are trusted, and their @mentions carry your full authority. That is only as safe as your server’s own sign-in. One per line.',
    keywords: 'trusted users people permission mention allow',
  },
  'comms-pickup': {
    page: 'integrations', heading: 'Who it listens to', label: 'Pickup users',
    hint: 'Who can **summon** the bot: an @mention in a monitored channel gives that thread to the monitoring tab. Their messages still only carry support-level authority. Authorized users can always summon. One per line.',
    keywords: 'support people mention channel monitor assign',
  },
  'comms-instructions': {
    page: 'integrations', heading: 'How it replies', label: 'Reply instructions',
    hint: 'How the agent should write on threads: tone, formatting, what to include or leave out, when to post. Added to the built-in rules, which can’t be changed here.',
    keywords: 'response style prompt guidance tone',
  },
} as const satisfies Record<string, SettingEntry>;

function toastsShown(p: PrefsView): boolean {
  return p.notificationMode !== 'disabled' && p.notificationMode !== 'native';
}

export type SettingId = keyof typeof PAGE_ENTRIES;

/** The id a Deshittification rule's row carries. */
export function ruleSettingId(ruleId: string): string {
  return `ds-${ruleId}`;
}

const RULE_ENTRIES: [string, SettingEntry][] = DESHITTIFY_GROUPS.flatMap((g) =>
  g.rules.map((r): [string, SettingEntry] => [
    ruleSettingId(r.id),
    { page: 'deshittify', heading: g.label, label: r.label, hint: r.summary, keywords: r.hint },
  ]),
);

/** Everything search looks through, the Deshittification rules included. */
export const CATALOG: ReadonlyMap<string, SettingEntry> = new Map<string, SettingEntry>([
  ...Object.entries(PAGE_ENTRIES),
  ...RULE_ENTRIES,
]);

export function setting(id: SettingId): SettingEntry {
  return PAGE_ENTRIES[id];
}

/** The setting to go to for `id`: itself, or the outermost switch that has to change first for it
 *  to be on screen. */
export function reachable(id: string, prefs: PrefsView): { id: string; hidden: boolean } {
  let at = id;
  for (let entry = CATALOG.get(at); entry?.behind && !entry.behind.shown(prefs); entry = CATALOG.get(at)) {
    at = entry.behind.id;
  }
  return { id: at, hidden: at !== id };
}
