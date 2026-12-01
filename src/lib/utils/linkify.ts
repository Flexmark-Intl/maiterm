/** Web addresses in plain agent-written text, as parts a component renders: the text between
 *  them and each address. Trailing punctuation a sentence puts after an address ("see
 *  https://x.dev/a.") stays text, and so does a closing bracket the address did not open. */
export type LinkPart = { text: string } | { url: string };

const URL_RE = /\bhttps?:\/\/[^\s<>"'`]+/g;
const TRAILING = /[.,;:!?'"]+$/;

function trimUrl(raw: string): string {
  let url = raw.replace(TRAILING, '');
  // Drop a closing bracket the address itself did not open: "(see https://x.dev/a)".
  for (;;) {
    const pair = ([['(', ')'], ['[', ']'], ['{', '}']] as const).find(([, c]) => url.endsWith(c));
    if (!pair || count(url, pair[1]) <= count(url, pair[0])) return url;
    url = url.slice(0, -1).replace(TRAILING, '');
  }
}

function count(s: string, ch: string): number {
  let n = 0;
  for (const c of s) if (c === ch) n++;
  return n;
}

export function linkParts(text: string): LinkPart[] {
  const out: LinkPart[] = [];
  let last = 0;
  for (const m of text.matchAll(URL_RE)) {
    const url = trimUrl(m[0]);
    if (!url || url.length <= 'https://'.length) continue;
    const at = m.index ?? 0;
    if (at > last) out.push({ text: text.slice(last, at) });
    out.push({ url });
    last = at + url.length;
  }
  if (last < text.length) out.push({ text: text.slice(last) });
  return out;
}

/** Only these leave the app for the browser or mail client; anything else is not a link. */
export function isExternalHref(href: string): boolean {
  return /^(https?:|mailto:)/i.test(href);
}
