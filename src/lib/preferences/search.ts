/** Finding a setting by what someone types (Preferences' search box).
 *
 *  Every word typed must match something about the setting; where it matches decides the order.
 *  A word matches from its start ("tab" doesn't
 *  find "stable"); four letters or more also match inside one ("resume" finds "autoresume"). */
import { CATALOG, type Platform, type SettingEntry } from './catalog';
import { PAGES, pageLabel, type PageId } from './pages';
import { plainText } from './rich';

export type SearchHit =
  | { kind: 'page'; page: PageId; label: string; score: number }
  | { kind: 'setting'; id: string; page: PageId; entry: SettingEntry; score: number };

/** Lower case, accents and typographic quotes flattened, so "dont" and "don't" both find "don’t". */
export function fold(text: string): string {
  return text
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .replace(/['’‘]/g, '')
    .toLowerCase();
}

function words(text: string): string[] {
  return fold(text).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
}

/** How well one typed word matches a field: 1 a whole word, 0.8 a word's start, 0.4 inside one. */
function fit(typed: string, field: string[]): number {
  let best = 0;
  for (const w of field) {
    if (w === typed) return 1;
    if (w.startsWith(typed)) best = Math.max(best, 0.8);
    else if (typed.length >= 4 && w.includes(typed)) best = Math.max(best, 0.4);
  }
  return best;
}

/** Fields by weight, each already split into words. */
type Field = [weight: number, words: string[]];

function score(typed: string[], fields: Field[]): number {
  let total = 0;
  for (const t of typed) {
    let best = 0;
    for (const [weight, field] of fields) best = Math.max(best, weight * fit(t, field));
    if (best === 0) return 0;
    total += best;
  }
  return total / typed.length;
}

interface Indexed {
  id: string;
  entry: SettingEntry;
  fields: Field[];
  label: string;
}

let index: Indexed[] | null = null;

function settings(): Indexed[] {
  index ??= [...CATALOG].map(([id, entry]) => ({
    id,
    entry,
    label: words(entry.label).join(' '),
    fields: [
      [10, words(entry.label)],
      [6, words(entry.keywords ?? '')],
      [5, words(entry.heading)],
      // Not the page's aliases: "codex" is one of AI Agents', and would match Claude's rows too.
      [4, words(pageLabel(entry.page))],
      [3, words(plainText(entry.hint ?? ''))],
    ],
  }));
  return index;
}

export function searchSettings(query: string, platform: Platform | null): SearchHit[] {
  const typed = words(query);
  if (typed.length === 0) return [];
  const phrase = typed.join(' ');
  const hits: SearchHit[] = [];
  for (const p of PAGES) {
    if (p.platform && p.platform !== platform) continue;
    // Just under a setting of the same name: the setting is the more exact answer.
    const s = score(typed, [[9.5, words(p.label)], [8, words(p.aliases.join(' '))]]);
    if (s > 0) hits.push({ kind: 'page', page: p.id, label: p.label, score: s });
  }
  for (const { id, entry, fields, label } of settings()) {
    if (entry.platform && entry.platform !== platform) continue;
    let s = score(typed, fields);
    if (s === 0) continue;
    if (label === phrase) s += 3;
    else if (label.startsWith(phrase)) s += 1;
    hits.push({ kind: 'setting', id, page: entry.page, entry, score: s });
  }
  // Ties keep the order of the pages and of the settings on them (sort is stable).
  return hits.sort((a, b) => b.score - a.score);
}
