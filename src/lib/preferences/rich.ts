/** The little markup a catalogue hint may use, parsed into pieces the row draws (RichText.svelte)
 *  and search reads as plain words: `code`, **strong**, and {mod} / {alt} for this platform's keys. */
import { altLabel, modLabel } from '$lib/utils/platform';

export interface RichPiece {
  kind: 'text' | 'code' | 'strong';
  text: string;
}

export function parseRich(source: string): RichPiece[] {
  const text = source.replaceAll('{mod}', modLabel).replaceAll('{alt}', altLabel);
  const pieces: RichPiece[] = [];
  let at = 0;
  for (const m of text.matchAll(/`([^`]+)`|\*\*([^*]+)\*\*/g)) {
    if (m.index > at) pieces.push({ kind: 'text', text: text.slice(at, m.index) });
    pieces.push(m[1] !== undefined ? { kind: 'code', text: m[1] } : { kind: 'strong', text: m[2] });
    at = m.index + m[0].length;
  }
  if (at < text.length) pieces.push({ kind: 'text', text: text.slice(at) });
  return pieces;
}

export function plainText(source: string): string {
  return parseRich(source).map((p) => p.text).join('');
}
