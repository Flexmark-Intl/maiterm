/** Comparing the files a decision offers (maiLink 0.37 options with a `file`), as the phone does:
 *  images side by side, audio and video takes on one timeline. The files reach the webview only
 *  through Rust's `decision://` scheme, by the asset id staging gave each option
 *  (mailink/decision_serve.rs), never by the option's path: an ssh tab's path isn't on this
 *  computer, and the webview never names a file. */

import { isWindows } from '$lib/utils/platform';
import type { DecisionFileInfo, TaskBlocker } from '$lib/tauri/types';

export type CompareKind = 'image' | 'audio' | 'video';

/** A staged option file's URL. Windows serves a custom scheme as `http://<scheme>.localhost`. */
export function decisionUrl(assetId: string, windows = isWindows()): string {
  return `${windows ? 'http://decision.localhost' : 'decision://localhost'}/${encodeURIComponent(assetId)}`;
}

/** The kind a stored type compares as, or null for anything else (a pdf, a text file). */
export function kindOfMime(mime: string): CompareKind | null {
  const m = mime.toLowerCase();
  if (m.startsWith('image/')) return 'image';
  if (m.startsWith('audio/')) return 'audio';
  if (m.startsWith('video/')) return 'video';
  return null;
}

/** The asset ids of a question's options, in order, or null unless EVERY option has one: a
 *  compare with a hole in it would leave a choice the human can't see or hear. */
export function optionAssetIds(b: Pick<TaskBlocker, 'options'> | null | undefined): string[] | null {
  const opts = b?.options ?? [];
  if (opts.length < 2) return null;
  const ids = opts.map((o) => o.file?.asset_id ?? '');
  return ids.every(Boolean) ? ids : null;
}

/** What the card compares, given each option's file facts in option order: one kind for every
 *  option, or null (a mixed set, a kind that doesn't compare, a file Rust doesn't know). A file no
 *  longer on disk still counts: the view shows it as gone rather than hiding the choice. */
export function compareKindOf(ids: string[], infos: DecisionFileInfo[]): CompareKind | null {
  const by = new Map(infos.map((i) => [i.asset_id, i]));
  const kinds = new Set(ids.map((id) => (by.has(id) ? kindOfMime(by.get(id)!.mime) : null)));
  if (kinds.size !== 1) return null;
  const [k] = kinds;
  return k ?? null;
}

/** `1:05`, `1:02:03`; `0:00` for anything that isn't a time yet. */
export function formatDuration(s: number): string {
  if (!Number.isFinite(s) || s < 0) return '0:00';
  const t = Math.floor(s);
  const h = Math.floor(t / 3600);
  const m = Math.floor((t % 3600) / 60);
  const sec = String(t % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`;
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 ** 2).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(1)} GB`;
}
