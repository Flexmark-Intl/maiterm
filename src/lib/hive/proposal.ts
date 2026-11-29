/**
 * `proposeHive` (docs/hive.md §3.7): an agent outside any Hive offers its human the Create sheet
 * filled in with its plan. This is the proposal's shape and its checks; nothing here creates
 * anything. The human's Create on the sheet stays the approval for the whole Hive (§7.3).
 */

import { MAX_BRIEF, MAX_BRIEF_FILES, slugify } from './model';
import { MAX_CAP } from './change';
import { HIVE_EFFORTS, HIVE_MODELS } from './defaults';
import { isSetupOnly } from './media';
import type { HiveDetectedTool } from '$lib/tauri/types';

/** What the sheet starts from when it opens on a proposal instead of a blank wizard. */
export interface HiveProposal {
  /** The agent tab that proposed it, and its name as the human knows it. */
  fromTabId: string;
  fromLabel: string;
  name: string;
  goal: string;
  brief: string;
  briefFiles: string[];
  /** Absolute paths; the first is the primary. */
  folders: string[];
  cap: number | null;
  workerModel: string | null;
  workerEffort: string | null;
  /** Capability ids (hive/media.rs catalogue) the plan needs made: the Create sheet opens "What it
   *  can make" with these rows open (docs/hive-media.md §8). Checked by Rust before it is set
   *  (`hive_media_check_requested`); `parseProposal` leaves it as asked. Read with `?? []`. */
  media?: string[];
  /** The coordinator's model and effort, when the agent suggested them; else the human's defaults.
   *  Read with `?? null`. */
  coordinatorModel?: string | null;
  coordinatorEffort?: string | null;
  /** Tool ids (`mcp:<server>`, `cli:<program>`, `skill:<name>`) ADDED to the human's default picks,
   *  never replacing them. `proposeHive` keeps only ids detected on this Mac (`checkProposedTools`).
   *  Read with `?? []`. */
  tools?: string[];
  /** Hosts every worker's sandbox may reach, and local database sockets workers may connect to: a
   *  grant the human sees on the sheet or the card before Create. Shape only here; Rust checks each
   *  at Create (`check_worker_grants`). Read with `?? []`. */
  workerHosts?: string[];
  workerSockets?: string[];
  /** What Review offers: a new Hive, or a New goal (§11.5) for a Done or paused Hive that already
   *  works in the proposal's primary folder, rather than a second Hive on the same repo. */
  target: ProposalTarget;
  /** Sidebar parent workspace (`parent_id`) when created as a new Hive — the proposing tab's
   *  top-level workspace (respecting one-level nesting), `null` for top-level (e.g. Overlord),
   *  or omitted on proposals filed before sidebar nesting. */
  parentWorkspaceId?: string | null;
  parentWorkspaceName?: string | null;
}

/** Minimal workspace shape needed to resolve a proposal's sidebar parent. */
export interface ParentCandidateWorkspace {
  id: string;
  name: string;
  overlord?: boolean;
  parent_id?: string | null;
  panes?: { tabs: { id: string }[] }[];
}

/** Resolve a workspace id to the top-level sidebar parent a new Hive may nest under (one level
 *  deep, matching Rust's `check_parent`). If `workspaceId` is itself nested under a top-level
 *  workspace in this window, walks up to that top-level parent. Overlord workspaces, missing ids,
 *  and deeper chains return `null` (top level). */
export function resolveParentWorkspace(
  workspaces: readonly ParentCandidateWorkspace[],
  workspaceId: string | null | undefined,
): { id: string; name: string } | null {
  if (!workspaceId) return null;
  const byId = new Map(workspaces.map((w) => [w.id, w]));
  const start = byId.get(workspaceId);
  if (!start || start.overlord) return null;
  const parent = start.parent_id && start.parent_id !== start.id ? byId.get(start.parent_id) : undefined;
  if (!parent) return { id: start.id, name: start.name };
  if (parent.overlord) return null;
  if (parent.parent_id && parent.parent_id !== parent.id && byId.has(parent.parent_id)) return null;
  return { id: parent.id, name: parent.name };
}

/** Resolve the sidebar parent for a Hive proposed by `fromTabId`: the proposing tab's workspace,
 *  or its top-level parent when that workspace is already nested. */
export function resolveProposalParent(
  workspaces: readonly ParentCandidateWorkspace[],
  fromTabId: string,
): { id: string; name: string } | null {
  const caller = workspaces.find((w) => (w.panes ?? []).some((p) => p.tabs.some((t) => t.id === fromTabId)));
  return caller ? resolveParentWorkspace(workspaces, caller.id) : null;
}

/** Strip a redundant leading parent-workspace prefix from a proposed Hive name when the Hive will
 *  sit nested under that parent in the sidebar (e.g. `"XYZ BUILD"` under `"XYZ"` → `"BUILD"`,
 *  `"maiDoc — Extraction"` under `"maiDoc"` → `"Extraction"`). Keeps the original name whenever
 *  the prefix isn't followed by a clear separator or nothing meaningful remains. */
export function shortNameForParent(name: string, parentName: string | null | undefined): string {
  const trimmed = name.trim();
  const parent = parentName?.trim();
  if (!trimmed || !parent) return trimmed;
  if (trimmed.length <= parent.length) return trimmed;
  if (trimmed.slice(0, parent.length).toLowerCase() !== parent.toLowerCase()) return trimmed;
  const rest = trimmed.slice(parent.length);
  const sep = rest.match(/^[\s:\-\u2013\u2014/\u00B7|>_]+/);
  if (!sep) return trimmed;
  const stripped = rest.slice(sep[0].length).trim();
  // Keep original if stripping leaves nothing slugifiable (Rust's `slugify` requires ASCII
  // `[A-Za-z0-9]` for branch names, so stripping `"XYZ — 日本語"` → `"日本語"` would fail Create).
  if (!stripped || !slugify(stripped)) return trimmed;
  return stripped;
}

export type ProposalTarget = { kind: 'new' } | { kind: 'new_goal'; workspaceId: string; hiveId: string; hiveName: string };

/** A workspace's Hive as `proposalTarget` reads it. */
export interface HiveCandidate {
  workspaceId: string;
  name: string;
  hive: { id: string; status: string; folders: { path: string }[] };
}

const samePath = (a: string, b: string) => a.replace(/[\\/]+$/, '') === b.replace(/[\\/]+$/, '');

/** A Done or paused Hive with the proposal's primary folder among its own takes it as a New goal;
 *  an active one is left alone (it has a goal), so that proposal stays a new Hive. */
export function proposalTarget(folders: string[], candidates: HiveCandidate[]): ProposalTarget {
  const primary = folders[0];
  if (!primary) return { kind: 'new' };
  const hit = candidates.find(
    (c) => (c.hive.status === 'done' || c.hive.status === 'paused') && c.hive.folders.some((f) => samePath(f.path, primary)),
  );
  return hit ? { kind: 'new_goal', workspaceId: hit.workspaceId, hiveId: hit.hive.id, hiveName: hit.name } : { kind: 'new' };
}

/** The longest name a proposal suggests; the human can type a longer one. */
const NAME_MAX = 60;

const isAbsolute = (p: string) => /^(\/|~\/|[A-Za-z]:[\\/]|\\\\)/.test(p);

function strings(v: unknown, field: string): string[] | string {
  if (v === undefined || v === null) return [];
  if (!Array.isArray(v) || v.some((x) => typeof x !== 'string')) return `${field} must be a list of paths.`;
  return [...new Set((v as string[]).map((s) => s.trim()).filter(Boolean))];
}

/** A name from the goal's first words, when the agent gave none. Strips a leading parent prefix
 *  before truncating so the parent name doesn't consume the 60-character budget. */
export function nameFromGoal(goal: string, parentName?: string | null): string {
  const first = goal.trim().split(/[.\n]/)[0].trim();
  const base = shortNameForParent(first, parentName);
  const cutToLimit = (s: string): string => {
    if (s.length <= NAME_MAX) return s;
    const cut = s.slice(0, NAME_MAX);
    const space = cut.lastIndexOf(' ');
    return (space > 20 ? cut.slice(0, space) : cut).trim();
  };
  const candidate = cutToLimit(base);
  return slugify(candidate) ? candidate : cutToLimit(first);
}

/** The tool's arguments as a proposal, or why they can't be one. `ownFolder` is the caller's
 *  folder, the default when it names none. Paths are only checked for shape here: Rust checks
 *  the brief files exist (`hive_check_brief_files`), and the sheet detects each folder. */
export function parseProposal(
  args: Record<string, unknown>,
  from: { tabId: string; label: string; ownFolder: string | null; parentWorkspace?: { id: string; name: string } | null },
): HiveProposal | string {
  const goal = typeof args.goal === 'string' ? args.goal.trim() : '';
  if (!goal) return 'goal is required: what the Hive should get done.';
  const brief = typeof args.brief === 'string' ? args.brief : '';
  if (brief.length > MAX_BRIEF) return `brief is ${brief.length} characters; the limit is ${MAX_BRIEF}. Attach the rest as brief_files.`;
  const briefFiles = strings(args.brief_files, 'brief_files');
  if (typeof briefFiles === 'string') return briefFiles;
  if (briefFiles.length > MAX_BRIEF_FILES) return `At most ${MAX_BRIEF_FILES} brief_files.`;
  const bad = briefFiles.find((p) => !isAbsolute(p));
  if (bad) return `brief_files must be absolute paths: ${bad} isn't.`;
  let folders = strings(args.folders, 'folders');
  if (typeof folders === 'string') return folders;
  const badFolder = folders.find((p) => !isAbsolute(p));
  if (badFolder) return `folders must be absolute paths: ${badFolder} isn't.`;
  if (!folders.length) {
    if (!from.ownFolder) return "Your folder isn't known: pass folders with the project folder's absolute path.";
    folders = [from.ownFolder];
  }
  let cap: number | null = null;
  if (args.cap !== undefined && args.cap !== null) {
    if (typeof args.cap !== 'number' || !Number.isInteger(args.cap) || args.cap < 1 || args.cap > MAX_CAP) return `cap is a whole number from 1 to ${MAX_CAP}.`;
    cap = args.cap;
  }
  const pick = (v: unknown, allowed: readonly string[], field: string): string | null | { error: string } => {
    if (v === undefined || v === null || v === '') return null;
    return typeof v === 'string' && allowed.includes(v) ? v : { error: `${field} is one of ${allowed.join(', ')}.` };
  };
  const workerModel = pick(args.worker_model, HIVE_MODELS, 'worker_model');
  if (workerModel && typeof workerModel === 'object') return workerModel.error;
  const workerEffort = pick(args.worker_effort, HIVE_EFFORTS, 'worker_effort');
  if (workerEffort && typeof workerEffort === 'object') return workerEffort.error;
  const coordinatorModel = pick(args.coordinator_model, HIVE_MODELS, 'coordinator_model');
  if (coordinatorModel && typeof coordinatorModel === 'object') return coordinatorModel.error;
  const coordinatorEffort = pick(args.coordinator_effort, HIVE_EFFORTS, 'coordinator_effort');
  if (coordinatorEffort && typeof coordinatorEffort === 'object') return coordinatorEffort.error;
  const media = strings(args.media, 'media');
  if (typeof media === 'string') return media.replace('a list of paths', 'a list of capability ids');
  const tools = strings(args.tools, 'tools');
  if (typeof tools === 'string') return tools.replace('a list of paths', 'a list of tool ids (mcp:<server>, cli:<program>, skill:<name>)');
  const workerHosts = strings(args.worker_hosts, 'worker_hosts');
  if (typeof workerHosts === 'string') return workerHosts.replace('a list of paths', 'a list of host names');
  const badHost = workerHosts.find((h) => /\s/.test(h));
  if (badHost) return `worker_hosts are bare host names (api.example.com, *.example.com): “${badHost}” isn't one.`;
  const workerSockets = strings(args.worker_sockets, 'worker_sockets');
  if (typeof workerSockets === 'string') return workerSockets.replace('a list of paths', 'a list of socket paths');
  const badSocket = workerSockets.find((s) => !s.startsWith('/'));
  if (badSocket) return `worker_sockets are full paths of local database sockets, such as /tmp/.s.PGSQL.5432: ${badSocket} isn't.`;
  let name: string;
  if (typeof args.name === 'string' && args.name.trim()) {
    const raw = args.name.trim();
    const shortened = shortNameForParent(raw, from.parentWorkspace?.name).slice(0, NAME_MAX).trim();
    name = shortened && slugify(shortened) ? shortened : raw.slice(0, NAME_MAX).trim();
  } else {
    name = nameFromGoal(goal, from.parentWorkspace?.name);
  }
  return {
    fromTabId: from.tabId,
    fromLabel: from.label,
    name,
    goal,
    brief,
    briefFiles,
    folders,
    cap,
    workerModel: workerModel as string | null,
    workerEffort: workerEffort as string | null,
    media,
    coordinatorModel: coordinatorModel as string | null,
    coordinatorEffort: coordinatorEffort as string | null,
    tools,
    workerHosts,
    workerSockets,
    target: { kind: 'new' },
    ...(from.parentWorkspace !== undefined
      ? {
          parentWorkspaceId: from.parentWorkspace?.id ?? null,
          ...(from.parentWorkspace ? { parentWorkspaceName: from.parentWorkspace.name } : {}),
        }
      : {}),
  };
}

/** A proposal's tool ids against this Mac's detection: those detected, in the proposal's order,
 *  and the rest, named back to the agent. A setup-only program (`cli:brew`) is never a worker's
 *  tool, so it is dropped as well. */
export function checkProposedTools(ids: readonly string[], detected: readonly Pick<HiveDetectedTool, 'id'>[]): { kept: string[]; dropped: string[] } {
  const have = new Set(detected.map((t) => t.id));
  const kept: string[] = [];
  const dropped: string[] = [];
  for (const id of ids) (have.has(id) && !isSetupOnly(id) ? kept : dropped).push(id);
  return { kept, dropped };
}

/** The tools a new Hive gets from a proposal: the human's default ids (already narrowed to this
 *  Mac) with the proposal's detected ids added, sorted; and which of them the proposal added. */
export function proposedToolPicks(defaults: readonly string[], proposed: readonly string[], detected: readonly Pick<HiveDetectedTool, 'id'>[]): { tools: string[]; added: string[] } {
  const base = new Set(defaults);
  const added = checkProposedTools(proposed, detected).kept.filter((id) => !base.has(id));
  return { tools: [...new Set([...defaults, ...added])].sort(), added: [...new Set(added)].sort() };
}
