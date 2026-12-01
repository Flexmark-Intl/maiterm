/** Every web or mail link in the app opens in the human's browser or mail client, wherever
 *  it is rendered (agent notes, Markdown cards, anything added later). Without this a click
 *  on an `<a href="https://…">` navigates maiTerm's own window. A surface that handles its own
 *  links calls `preventDefault`, and this leaves the click alone. */
import { open as shellOpen } from '@tauri-apps/plugin-shell';
import { warn as logWarn } from '@tauri-apps/plugin-log';
import { isExternalHref } from './linkify';

/** Open a web or mail address outside the app. Anything else is ignored. */
export function openExternal(href: string): void {
  if (!isExternalHref(href)) return;
  shellOpen(href).catch((err) => void logWarn(`open link failed: ${String(err)}`));
}

export function installExternalLinks(): () => void {
  const onClick = (e: MouseEvent) => {
    if (e.defaultPrevented || e.button !== 0) return;
    const a = (e.target as Element | null)?.closest?.('a[href]') as HTMLAnchorElement | null;
    if (!a || !isExternalHref(a.getAttribute('href') ?? '')) return;
    e.preventDefault();
    openExternal(a.href);
  };
  document.addEventListener('click', onClick);
  return () => document.removeEventListener('click', onClick);
}
