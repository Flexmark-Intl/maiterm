/** The pages of Preferences and how the side list groups them.
 *
 *  A page's `label` is what agents and the rest of the app call it ("Preferences → MCP servers"),
 *  so rename one only together with those messages (grep for `Preferences →`). `aliases` are the
 *  names it, or a page merged into it, used to have: search still finds it by them. */
import type { Platform, PrefsView } from './catalog';

export const PAGE_GROUPS = [
  {
    label: 'maiTerm',
    pages: [
      { id: 'general', label: 'General', aliases: ['updates', 'permissions', 'startup'] },
      { id: 'appearance', label: 'Appearance', aliases: ['look'] },
      { id: 'terminal', label: 'Terminal', aliases: ['scrollback', 'shell'] },
      { id: 'tabs', label: 'Tabs & workspaces', aliases: ['tabs', 'workspace', 'sidebar'] },
      { id: 'files', label: 'Files', aliases: ['file tree', 'explorer'], on: (p: PrefsView) => p.fileTreeEnabled },
      { id: 'notes', label: 'Notes', aliases: [] },
      { id: 'notifications', label: 'Notifications', aliases: ['alerts'] },
      { id: 'backup', label: 'Backup', aliases: ['export', 'import'] },
    ],
  },
  {
    label: 'Agents',
    pages: [
      { id: 'claude_code', label: 'AI Agents', aliases: ['claude code', 'codex', 'antigravity'] },
      { id: 'accounts', label: 'Accounts', aliases: ['logins', 'sign in'], on: (p: PrefsView) => p.accountsEnabled },
      { id: 'agent_defaults', label: 'Agent Defaults', aliases: ['model', 'effort'] },
      { id: 'deshittify', label: 'Deshittification', aliases: ['telemetry', 'privacy'] },
    ],
  },
  {
    label: 'Automation',
    pages: [
      { id: 'overlord', label: 'Overlord', aliases: ['supervisor'], on: (p: PrefsView) => p.overlordEnabled },
      { id: 'hive', label: 'Hive', aliases: ['queen', 'workers'] },
      { id: 'tasks', label: 'Tasks & mesh', aliases: ['stack', 'services'] },
      { id: 'triggers', label: 'Triggers', aliases: ['patterns', 'regex'] },
    ],
  },
  {
    label: 'Connections',
    pages: [
      { id: 'mailink', label: 'maiLink', aliases: ['phone', 'mobile'], on: (p: PrefsView) => p.mailinkEnabled },
      { id: 'browser', label: 'Chrome extension', aliases: ['browser'], on: (p: PrefsView) => p.browserLinkEnabled },
      { id: 'mcp', label: 'MCP servers', aliases: ['tools', 'connectors'] },
      { id: 'mail', label: 'Mail', aliases: ['email'], platform: 'mac', on: (p: PrefsView) => p.mailEnabled },
      { id: 'integrations', label: 'Integrations', aliases: ['mattermost', 'chat'] },
    ],
  },
] as const satisfies readonly PageGroup[];

export interface PageGroup {
  label: string;
  pages: readonly Page[];
}

export interface Page {
  id: string;
  label: string;
  aliases: readonly string[];
  platform?: Platform;
  /** An optional feature with a main switch: the side list says "On" beside it while it is. */
  on?: (prefs: PrefsView) => boolean;
}

export type PageId = (typeof PAGE_GROUPS)[number]['pages'][number]['id'];

export const PAGES: readonly (Page & { id: PageId })[] = PAGE_GROUPS.flatMap((g) => [...g.pages]);

/** Pages that were merged into another one. The last page shown is remembered by id, and a link
 *  may still carry an old one. */
const MERGED: Record<string, PageId> = {
  ui: 'terminal',
  updates: 'general',
  permissions: 'general',
  workspace: 'tabs',
};

/** The page a saved or linked id means today, or null. */
export function resolvePage(id: string | null | undefined, platform: Platform | null): PageId | null {
  if (!id) return null;
  const page = PAGES.find((p) => p.id === (Object.hasOwn(MERGED, id) ? MERGED[id] : id));
  if (!page || (page.platform && page.platform !== platform)) return null;
  return page.id;
}

export function pageLabel(id: PageId): string {
  return PAGES.find((p) => p.id === id)!.label;
}
