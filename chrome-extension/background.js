// The maiTerm extension's service worker (docs/browser-link.md): finds each running maiTerm over
// native messaging, holds one WebSocket to each, keeps the human's links, and runs the actions
// maiTerm relays from an agent on its linked tabs. Each Chrome tab has one target. Private
// handles are local to one agent (b1…), shared handles are unique within maiTerm (s1…).

import { runAction, hasUnsaved, closeTab, detach, forget, release, setPaused, PAUSED } from './driver.js';
import { mark, unmark, gather, heldByHuman, retitle, releaseIfOurs, sweepOrphans, titleFor } from './marker.js';

const PROTOCOL = 1;
const VERSION = chrome.runtime.getManifest().version;
/** One host per maiTerm build: an installed maiTerm and a dev one can both be linked. */
const HOSTS = ['com.maiterm.browser', 'com.maiterm.browser_dev'];
const PING_MS = 20000;

/**
 * host → { ws, status, instance, error, nextId, pending: Map<id, {resolve, reject}> }
 * status: connecting | connected | not_running | not_installed | refused | disconnected
 */
const conns = new Map(HOSTS.map((h) => [h, { status: 'disconnected', pending: new Map(), nextId: 1 }]));

// ── links (chrome.storage.local: kept through a browser restart and an extension update) ────
// A Chrome tab id lasts only as long as the browser does. When the browser restarts, a link whose
// tab is gone WAITS (`pendingLinks`) for the tab Chrome restores at the same address, and comes back
// under the restored tab's id with the same handle (`adoptRestored`). An extension update keeps the
// tab ids, so those links stay as they are.

/** @returns {Promise<Array<{host, scope?, targetId?, maitermTabId?, maitermTabName, maitermWorkspaceName?, chromeTabId, handle, openedBy, agentOpened?, title, url, purpose?, placement?}>>} */
async function getLinks() {
  const { links } = await chrome.storage.local.get('links');
  return links ?? [];
}

/** Handle floors kept for this many agents, newest first: an agent tab id is never reused. */
const FLOORS_KEEP = 200;

async function setLinks(links) {
  // Private handle floors per agent and one shared floor per maiTerm, sent on `hello` so a restarted maiTerm
  // never gives a closed tab's handle to a new page.
  const { handleFloors = {} } = await chrome.storage.local.get('handleFloors');
  for (const l of links) {
    const n = Number(/^[bs](\d+)$/.exec(l.handle ?? '')?.[1] ?? 0);
    const key = `${l.host} ${l.maitermTabId ?? '@shared'}`;
    if (n > (handleFloors[key] ?? 0)) {
      delete handleFloors[key];
      handleFloors[key] = n;
    }
  }
  const keys = Object.keys(handleFloors);
  for (const k of keys.slice(0, Math.max(0, keys.length - FLOORS_KEEP))) delete handleFloors[k];
  await chrome.storage.local.set({ links, handleFloors });
  await paintBadges(links);
}

async function handleFloorsFor(host) {
  const { handleFloors = {} } = await chrome.storage.local.get('handleFloors');
  const out = {};
  for (const [key, n] of Object.entries(handleFloors)) {
    const [h, id] = key.split(' ');
    if (h === host) out[id] = n;
  }
  return out;
}

/** Every change to the links runs here, one at a time. Each one reads, awaits and writes, and two
 *  interleaved (a re-link racing maiTerm's `unlinked` for the old tab) lost the newer write. */
let linksQueue = Promise.resolve();
function mutateLinks(fn) {
  const run = linksQueue.then(async () => {
    const links = await getLinks();
    const next = await fn(links);
    if (next) await setLinks(next);
  });
  linksQueue = run.catch(() => {});
  return run;
}

/** Read links after any in-flight `mutateLinks` (such as `link()` or `hello` reconciliation) finishes. */
function readLinksQueued() {
  return linksQueue.then(() => getLinks());
}

async function paintBadges(links) {
  const tabs = await chrome.tabs.query({});
  for (const t of tabs) {
    // The handle the agent knows the tab by, so the human can tell which page it means.
    const link = links.find((l) => l.chromeTabId === t.id);
    chrome.action.setBadgeText({ tabId: t.id, text: link ? link.handle || 'ON' : '' }).catch(() => {});
  }
  // Amber while paused: the handles stay, and so do the links.
  chrome.action.setBadgeBackgroundColor({ color: paused ? '#b45309' : '#78716c' }).catch(() => {});
}

// ── paused (the human closed Chrome's debugging bar, §1.4) ──────────────────
// Closing the bar is the human saying "not now" (a screen share, a training), and Chrome detaches
// every session. The links are kept; nothing attaches again (an attach brings the bar straight back)
// until they press Resume in the popup. Kept in storage.local, so it holds through a restart.

/** null until read from storage; a pause or resume before that wins over what storage said. */
let paused = null;
const pausedLoaded = chrome.storage.local.get('paused').then(
  ({ paused: p }) => {
    if (paused === null) setPausedState(!!p);
  },
  () => {
    if (paused === null) setPausedState(false);
  },
);

function setPausedState(v) {
  paused = v;
  setPaused(v);
}

async function isPaused() {
  await pausedLoaded;
  return paused;
}

function pause() {
  if (paused === true) return;
  setPausedState(true);
  chrome.storage.local.set({ paused: { since: Date.now() } }).catch(() => {});
  getLinks().then(paintBadges, () => {});
}

async function resume() {
  setPausedState(false);
  await chrome.storage.local.remove('paused');
  await paintBadges(await getLinks());
}

/** The human's "drop them all": every link ends (its agent is told it was unlinked), links waiting
 *  since a restart are forgotten, and nothing is left paused. */
async function disconnectAll() {
  const ids = [...new Set((await readLinksQueued()).map((l) => l.chromeTabId))];
  for (const id of ids) {
    forget(id);
    agentActed.delete(id);
    agentActing.delete(id);
  }
  await Promise.all(ids.map((id) => unlinkChromeTab(id, 'unlinked')));
  await mutateLinks(async (links) => {
    await chrome.storage.local.set({ pendingLinks: [] });
    await sweepOrphans(links, []);
    return null;
  });
  await resume();
}

// ── agents finding tabs and asking to link them (§4.2) ──────────────────────
// Agents search the open tabs freely and ask to link some on a card in maiTerm; only the human's
// approval links them (Darryl, 2026-12-20). Each is a popup switch, on unless turned off.

const TAB_REQUESTS_DEFAULT = { find: true, newTab: true };

async function getTabRequests() {
  const { tabRequests } = await chrome.storage.local.get('tabRequests');
  return { ...TAB_REQUESTS_DEFAULT, ...(tabRequests ?? {}) };
}

/** The human flipped a switch: kept, and every connected maiTerm told (an older one ignores it). */
async function setTabRequests(next) {
  const now = { ...(await getTabRequests()), ...next };
  const clean = { find: now.find === true, newTab: now.newTab === true };
  await chrome.storage.local.set({ tabRequests: clean });
  await Promise.all(
    HOSTS.filter((h) => conns.get(h).status === 'connected').map((h) => request(h, 'settings', { tabRequests: clean }, 2000).catch(() => {})),
  );
  return clean;
}

// ── bringing a linked tab to the front (§4.3) ───────────────────────────────
// Two popup switches the human flips per session (Darryl, 2026-12-20): when a link is made (by
// them, a page an agent drives, or an approved request), and whenever an agent acts in a linked
// tab. The second takes focus from whatever they are doing, so it starts off. Kept here only:
// maiTerm never needs them.

const FOCUS_DEFAULT = { onLink: true, onActivity: false };
/** What counts as activity: an agent changing the page. Reads (snapshot, console, network,
 *  screenshot, wait) don't, and neither does eval, which agents mostly use to read. */
const FOCUS_ACTIONS = new Set(['click', 'type', 'press', 'navigate', 'upload']);

async function getFocus() {
  const { focus } = await chrome.storage.local.get('focus');
  return { ...FOCUS_DEFAULT, ...(focus ?? {}) };
}

async function setFocus(next) {
  const now = { ...(await getFocus()), ...next };
  const clean = { onLink: now.onLink === true, onActivity: now.onActivity === true };
  await chrome.storage.local.set({ focus: clean });
  return clean;
}

/** Select the tab and raise its window. Best effort: a tab closing meanwhile is not an error. */
async function bringToFront(chromeTabId) {
  try {
    // Already in front (the human linked it from the popup on this tab): touching the window
    // could close the popup before they write what the tab is for.
    const now = await chrome.tabs.get(chromeTabId);
    if (now.active && (await chrome.windows.get(now.windowId)).focused) return;
    const t = await chrome.tabs.update(chromeTabId, { active: true });
    await chrome.windows.update(t.windowId, { focused: true });
  } catch {
    // gone, or its window can't be raised
  }
}

const FIND_MAX = 50;

/** Pages an agent can't work in: what the driver refuses (Chrome's own pages, the web store). */
function workable(url) {
  return /^(https?|file):/i.test(url ?? '') && !/chromewebstore\.google\.com|chrome\.google\.com\/webstore/.test(url);
}

/** Origin and path only: a query or fragment can carry a token. */
function addressOf(url) {
  try {
    const u = new URL(url);
    return u.protocol === 'file:' ? `file://${u.pathname}` : `${u.origin}${u.pathname}`;
  } catch {
    return '';
  }
}

/** A title without the address's query or fragment: a page with no <title> is titled with its
 *  whole address, which would carry the token `addressOf` leaves out. */
function titleOf(title, url) {
  let out = String(title ?? '');
  try {
    const u = new URL(url);
    // Chrome titles an untitled page with its address made readable (scheme dropped, escapes
    // decoded), so an exact match isn't enough: a title that IS the address is cut at its query.
    const bare = out.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '');
    if (u.host && bare.toLowerCase().startsWith(u.host.toLowerCase())) out = bare.split(/[?#]/)[0];
    const decode = (s) => {
      try {
        return decodeURIComponent(s);
      } catch {
        return s;
      }
    };
    // The host may be shown in Unicode (an international domain) and the query only partly
    // decoded: wherever the page's path is followed by its `?` or `#`, cut there.
    if (u.search || u.hash) {
      for (const path of [u.pathname, decode(u.pathname)]) {
        const at = [`${path}?`, `${path}#`].map((s) => out.indexOf(s)).filter((i) => i >= 0);
        if (at.length) out = out.slice(0, Math.min(...at) + path.length);
      }
    }
    for (const part of [u.search, u.hash, u.search.slice(1), u.hash.slice(1)].flatMap((p) => [p, decode(p)])) {
      if (part.length > 1) out = out.split(part).join('');
    }
  } catch {
    // no address to strip
  }
  return out;
}

/** Open tabs, never incognito, with every word of `query` in the title or address; or exactly
 *  the tabs `chromeTabIds` names (maiTerm re-reading the ones an agent asks for). */
async function findTabs(host, { query = '', chromeTabIds, limit = FIND_MAX } = {}) {
  const links = await readLinksQueued();
  const words = String(query).toLowerCase().split(/\s+/).filter(Boolean);
  const out = [];
  for (const t of await chrome.tabs.query({})) {
    if (t.incognito) continue;
    const url = t.url || t.pendingUrl || '';
    if (!workable(url)) continue;
    const title = titleOf(t.title, url);
    if (Array.isArray(chromeTabIds) ? !chromeTabIds.includes(t.id) : !words.every((w) => `${title} ${addressOf(url)}`.toLowerCase().includes(w))) continue;
    const l = links.find((x) => x.chromeTabId === t.id);
    out.push({
      chromeTabId: t.id,
      title,
      url: addressOf(url),
      active: t.active,
      linked: l ? { here: l.host === host, scope: l.scope ?? 'tab', target: l.maitermTabId ?? l.targetId } : null,
    });
    if (out.length >= Math.min(Number(limit) || FIND_MAX, FIND_MAX)) break;
  }
  return { tabs: out };
}

/** The window an agent's new tab opens in: the one with most of its own linked tabs (`mark` then
 *  groups it with them), the latest linked deciding a tie. With none of its own open, the one with
 *  the shared tabs it can use (`near`, from maiTerm); with no linked tab at all, the window the
 *  human last used. Never an incognito one (with "Allow in incognito" on, the last used may be), nor
 *  a popup window. Null when there is none: the tab gets a new window. */
async function windowForAgent(host, target, near = []) {
  const usable = (await chrome.windows.getAll({ windowTypes: ['normal'] })).filter((w) => !w.incognito).map((w) => w.id);
  const mostIn = async (ids) => {
    const count = new Map();
    let best = null;
    // Latest linked first, so a later window has to have more, not as many.
    for (const id of [...ids].reverse()) {
      const w = (await chrome.tabs.get(id).catch(() => null))?.windowId;
      if (!usable.includes(w)) continue;
      count.set(w, (count.get(w) ?? 0) + 1);
    }
    for (const [w, n] of count) if (best == null || n > count.get(best)) best = w;
    return best;
  };
  const own = (await readLinksQueued())
    .filter((l) => l.host === host && (l.scope ?? 'tab') === 'tab' && l.maitermTabId === target?.id)
    .map((l) => l.chromeTabId);
  const win = (await mostIn(own)) ?? (await mostIn(near));
  if (win != null) return win;
  const last = await chrome.windows.getLastFocused({ windowTypes: ['normal'] }).catch(() => null);
  return usable.includes(last?.id) ? last.id : usable[0] ?? null;
}

/** The human approved an agent's request: link these tabs (and open the new one) to it. Each is
 *  checked again: the switch, still open and not incognito, still on the card's site, and linked
 *  to no one (a link MOVES a tab, which would take it from another agent). */
async function linkTabs(host, { target, tabs = [], open } = {}) {
  const allow = await getTabRequests();
  const linked = [];
  const failed = [];
  if (tabs.length && !allow.find) {
    for (const t of tabs) failed.push({ url: t.url, error: 'your human turned off agents asking for their tabs, in the extension' });
  }
  for (const want of allow.find ? tabs : []) {
    const t = await chrome.tabs.get(want.chromeTabId).catch(() => null);
    const url = t ? t.url || t.pendingUrl || '' : '';
    let error = null;
    if (!t || t.incognito) error = 'the tab is closed';
    else if (!workable(url)) error = 'the tab is on a page maiTerm can’t work in';
    else {
      try {
        if (new URL(url).origin !== new URL(want.url).origin) error = 'the tab is on another site now';
      } catch {
        error = 'the tab is on another site now';
      }
    }
    if (!error) {
      const l = (await readLinksQueued()).find((x) => x.chromeTabId === t.id);
      if (l && (l.host !== host || (l.maitermTabId ?? l.targetId) !== target?.id)) error = 'the tab was linked to someone else meanwhile';
      else if (l) {
        linked.push({ chromeTabId: t.id, handle: l.handle, url: addressOf(url) });
        continue;
      }
    }
    if (error) {
      failed.push({ url: want.url, error });
      continue;
    }
    try {
      const entry = await link(host, target, t, undefined, { onlyIfFree: true });
      linked.push({ chromeTabId: t.id, handle: entry?.handle ?? '', url: addressOf(url) });
    } catch (e) {
      failed.push({ url: want.url, error: String(e?.message ?? e) });
    }
  }
  if (open?.url) {
    if (!allow.newTab) {
      failed.push({ url: open.url, error: 'your human turned off agents asking for a new tab, in the extension' });
    } else if (!/^https?:\/\//i.test(open.url)) {
      failed.push({ url: open.url, error: 'only an http(s) address opens' });
    } else {
      try {
        // Behind what they are looking at, unless "bring to front when a tab is linked" is on.
        const windowId = await windowForAgent(host, target, open.near);
        const t = windowId != null
          ? await chrome.tabs.create({ url: open.url, active: false, windowId })
          : (await chrome.windows.create({ url: open.url, focused: false, incognito: false })).tabs[0];
        try {
          if (t.incognito) throw new Error('it would have opened in an incognito window');
          const entry = await link(host, target, { id: t.id, title: t.title ?? '', url: open.url }, undefined, { onlyIfFree: true, agentOpened: true });
          linked.push({ chromeTabId: t.id, handle: entry?.handle ?? '', url: addressOf(open.url) });
        } catch (e) {
          // Opened only for the agent: not left behind unlinked.
          await chrome.tabs.remove(t.id).catch(() => {});
          throw e;
        }
      } catch (e) {
        failed.push({ url: open.url, error: String(e?.message ?? e) });
      }
    }
  }
  return { linked, failed };
}

// ── agents closing tabs (§4.4) ──────────────────────────────────────────────
// An agent closes a tab it opened itself; any other only on the human's approval in maiTerm
// (Darryl, 2026-12-21). Whose a tab is, is decided HERE, from the link's `agentOpened`: set when an
// approved request opened the tab or the agent's own action did, and gone once the human links the
// tab anywhere themselves. Never for a shared link: which of its agents opened a page isn't known.

const ownTab = (l, target) => l?.agentOpened === true && (l.scope ?? 'tab') === 'tab' && l.maitermTabId === target?.id;

/** `addressOf`, and Chrome's own pages by name. For a card: no query, no fragment. */
function shownAddress(url) {
  return /^(https?|file):/i.test(url) ? addressOf(url) : url.split(/[?#]/)[0];
}

/** Which page a tab shows, query and fragment included (a one-page app keeps its page there), as a
 *  digest: a card names it without either, and approving "/order" must not close another order.
 *  Nothing a reader could take a token from. */
async function pageKey(url) {
  const d = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(url));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/** Tabs being closed for an agent: it is told by the answer, not again as news. */
const closingForAgent = new Set();

/** Close one tab for an agent. Resolves to null, or why it is still open. */
async function closeForAgent(id, discard) {
  closingForAgent.add(id);
  let gone;
  const removed = new Promise((resolve) => {
    gone = (tabId) => tabId === id && resolve();
    chrome.tabs.onRemoved.addListener(gone);
  });
  try {
    const r = await closeTab(id, { discard, removed });
    if (r === 'closed' || !(await isTabOpen(id))) return null;
    return r === 'unsaved' ? 'it has unsaved changes, so it was left open' : 'it did not close';
  } catch (e) {
    if (!(await isTabOpen(id))) return null;
    return `it was left open, since maiTerm couldn’t check it for unsaved changes (${String(e?.message ?? e)})`;
  } finally {
    chrome.tabs.onRemoved.removeListener(gone);
    // The listener that unlinks it has read this by now (they run in the order they were added).
    closingForAgent.delete(id);
    // Attached only to check a tab nobody linked: let go, or Chrome's debugging bar stays on it.
    if (!(await readLinksQueued()).some((l) => l.chromeTabId === id)) await detach(id);
  }
}

/** `check`: what each tab is, for the card and to tell an agent's own from the rest. Otherwise
 *  close them: `own` only while it is still the agent's own, the rest (approved on a card) only
 *  while it shows the page the card named and no other agent holds it. Unsaved changes are never
 *  lost without the card having said so (`dirty`): even an agent's own tab then needs the human. */
async function closeTabs(host, { target, tabs = [], check = false } = {}) {
  const allow = await getTabRequests();
  const prepare = async (want) => {
    const t = await chrome.tabs.get(want.chromeTabId).catch(() => null);
    if (!t) return { error: 'the tab is already closed' };
    const l = (await readLinksQueued()).find((x) => x.chromeTabId === t.id);
    // Not the agent's: same answer as a search gives, so an incognito tab doesn't exist.
    if (!l && t.incognito) return { error: 'the tab is already closed' };
    if (!l && !allow.find) return { error: 'your human turned off agents asking for their tabs, in the extension' };
    const mine = l && l.host === host && (l.targetId != null ? l.handle === want.handle : l.maitermTabId === target?.id);
    if (l && !mine) return { error: 'the tab is linked to another agent' };
    const url = tabUrl(t);
    const seen = { title: titleOf(t.title, url), url: shownAddress(url), page: await pageKey(url), own: ownTab(l, target) };
    if (check) {
      // Only a linked tab: looking attaches the debugger, which nobody agreed to on the others.
      if (l) seen.dirty = await hasUnsaved(t.id).catch(() => false);
      if (seen.dirty) seen.own = false;
      return seen;
    }
    if (want.own ? !seen.own : seen.page !== want.page) {
      return { error: want.own ? 'your human linked the tab themselves meanwhile, so closing it needs their approval' : 'the tab shows another page now' };
    }
    return seen;
  };
  const one = async (want) => {
    const r = await prepare(want);
    if (check || r.error) return { chromeTabId: want.chromeTabId, ...r };
    const error = await closeForAgent(want.chromeTabId, !want.own && want.dirty === true);
    return { chromeTabId: want.chromeTabId, ...r, closed: !error, ...(error ? { error } : {}) };
  };
  // Every tab the browser has: closing them would quit Chrome on Windows and Linux.
  const going = new Set(tabs.map((t) => t.chromeTabId));
  const spare = !check && !(await chrome.tabs.query({})).some((t) => !going.has(t.id)) ? await chrome.tabs.create({ active: false }) : null;
  // Together: one page that doesn't answer must not hold up the rest.
  const out = await Promise.all(tabs.map((want) => one(want).catch((e) => ({ chromeTabId: want.chromeTabId, error: String(e?.message ?? e) }))));
  if (spare && out.some((t) => !t.closed)) await chrome.tabs.remove(spare.id).catch(() => {});
  return { tabs: out };
}

function browserName() {
  if (navigator.brave) return 'Brave';
  const brands = navigator.userAgentData?.brands?.map((b) => b.brand) ?? [];
  if (brands.includes('Microsoft Edge')) return 'Edge';
  if (brands.includes('Opera')) return 'Opera';
  if (brands.includes('Google Chrome')) return 'Chrome';
  return 'Chromium';
}

/** Stable per-profile identifier so a reconnecting browser replaces any stale half-open socket in maiTerm. */
let clientIdPromise;
function getClientId() {
  clientIdPromise ??= (async () => {
    const { clientId } = await chrome.storage.local.get('clientId');
    if (clientId) return clientId;
    const fresh = crypto.randomUUID();
    await chrome.storage.local.set({ clientId: fresh });
    return fresh;
  })().catch((e) => {
    clientIdPromise = undefined;
    throw e;
  });
  return clientIdPromise;
}

function isDeadTabError(err) {
  if (err?.isPageException) return false;
  return /no tab with (?:given )?id|no target with given id/i.test(String(err?.message ?? err));
}

async function isTabOpen(chromeTabId) {
  return chrome.tabs.get(chromeTabId).then(
    () => true,
    () => false,
  );
}

/** Drop stored links whose Chrome tab no longer exists and notify their maiTerm instance.
 *  Must run inside `mutateLinks`. Returns the pruned array, or null when nothing changed. */
async function filterLiveLinks(links) {
  if (!links.length) return null;
  let tabs;
  try {
    tabs = await chrome.tabs.query({});
  } catch {
    return null;
  }
  const open = new Set(tabs.map((t) => t.id));
  const dead = links.filter((l) => !open.has(l.chromeTabId));
  if (!dead.length) return null;
  for (const l of dead) {
    forget(l.chromeTabId);
    agentActed.delete(l.chromeTabId);
    agentActing.delete(l.chromeTabId);
    // Fire without awaiting inside `linksQueue` (ws.send runs synchronously in FIFO order) so a
    // half-open socket never stalls popup open or `hello` handshakes.
    request(l.host, 'unlink', { chromeTabId: l.chromeTabId, reason: 'closed' }, 2000).catch(() => {});
  }
  return links.filter((l) => open.has(l.chromeTabId));
}

async function pruneDeadLinks() {
  await mutateLinks((links) => filterLiveLinks(links));
}

// ── after a browser restart ─────────────────────────────────────────────────

/** How long a link waits for the human to link it back after a restart. Chrome restores tabs
 *  before this worker starts, so most match at once; the rest (two tabs at one address, a crash's
 *  "Restore pages?") are offered in the popup until then. */
const PENDING_MS = 10 * 60 * 1000;

/** @returns {Promise<Array<link & {pendingSince: number}>>} links waiting for their restored tab */
async function getPending() {
  const { pendingLinks } = await chrome.storage.local.get('pendingLinks');
  return pendingLinks ?? [];
}

/** A waiting link's name in the popup: the host and the tab id it had before the restart. */
const pendingKey = (p) => p.pendingId ?? `${p.host} ${p.chromeTabId}`;

/** A restored tab that hasn't loaded yet still reports its address. */
const tabUrl = (t) => t.url || t.pendingUrl || '';

/** Only a page's own address identifies it; a new tab or a blank page could be anything. */
const matchable = (url) => /^(https?|file):/i.test(url ?? '');

/** Tab ids open lately, kept to tell a browser restart from the extension's own restart. Written
 *  only inside `mutateLinks`: an alarm at browser start writing the NEW ids before the startup
 *  check read the old ones would make a restart look like an update, and lose every link. */
const OPEN_IDS_KEEP = 50;
async function noteOpenTabs(tabs) {
  tabs ??= await chrome.tabs.query({}).catch(() => null);
  if (tabs?.length) await chrome.storage.local.set({ openTabIds: tabs.slice(-OPEN_IDS_KEEP).map((t) => t.id) });
}

/** At a fresh session: did the browser restart, or only the extension (an update or reload)?
 *  Chromium never gives a tab id out twice in a profile (measured in Chrome for Testing: the ids
 *  after a restart carry on past the last session's), so after a restart none of the tab ids open
 *  before it are open, and after the extension's own restart they still are. Nothing recorded (a
 *  first start, an update from 0.4.1) reads as a restart: there are no links to keep by id then. */
async function browserRestarted(tabs) {
  const { openTabIds = [] } = await chrome.storage.local.get('openTabIds');
  const open = new Set(tabs.map((t) => t.id));
  return !openTabIds.some((id) => open.has(id));
}

/** Is session storage empty? Chrome empties it when the browser starts and when the extension is
 *  updated, reloaded or turned off and on, and never during a session. */
async function freshSession() {
  const { alive } = await chrome.storage.session.get('alive');
  if (alive) return false;
  await chrome.storage.session.set({ alive: true });
  return true;
}

/**
 * Must run inside `mutateLinks`. At a fresh session (`fresh`) after a BROWSER restart
 * (`browserRestarted`), every link waits, and ONLY then, when the open tabs are the ones Chrome
 * restored, each waiting link takes a tab at exactly its address when that tab is the only
 * candidate for it and for no other waiting link (tabs at one address are told apart by the group
 * title the link's tab had: "workspace/agent tab"). After an extension update or reload the links
 * stay as they are. Anything left waits for the human (the popup, `only`): a tab opened or
 * navigated later is not evidence, and the one candidate left when the human navigates its twin
 * away is not their choice. A waiting link gives up after PENDING_MS.
 * @returns {Promise<{links, changed: boolean, matched: Array, expired: number}>}
 */
async function adoptRestored(links, { fresh = false, only } = {}) {
  let pending = await getPending();
  if (!fresh && !pending.length) return { links, changed: false, matched: [], expired: 0 };
  let tabs;
  try {
    tabs = await chrome.tabs.query({});
  } catch {
    return { links, changed: false, matched: [], expired: 0 };
  }
  const now = Date.now();
  let changed = false;
  const titles = new Map((await chrome.tabGroups.query({}).catch(() => [])).map((g) => [g.id, g.title]));
  const restart = fresh && (await browserRestarted(tabs));
  if (restart) {
    // Every tab has a new id: every link waits, and is matched once below. The ones still waiting
    // from the session before get a new wait in this one.
    const waiting = links.map((l) => ({ ...l, pendingSince: now, pendingId: crypto.randomUUID() }));
    pending = [...pending.map((p) => ({ ...p, pendingSince: now })), ...waiting].filter((p) => matchable(p.url));
    changed = links.length > 0;
    links = [];
  }
  // An update or reload keeps tab ids: every link stays as it was, its group and place included
  // (one closed meanwhile goes in the prune), and what was waiting goes on waiting for the human.
  if (fresh) await noteOpenTabs(tabs);
  const before = pending.length;
  pending = pending.filter((p) => now - p.pendingSince < PENDING_MS);
  const expired = before - pending.length;

  const taken = new Set(links.map((l) => l.chromeTabId));
  const matched = [];
  const adopt = async (p, t) => {
    const { pendingSince: _, ...entry } = { ...p, chromeTabId: t.id, title: t.title || p.title, url: tabUrl(t) };
    // Back in the group Chrome restored for it: where it was before is gone with the old ids, so
    // the link's end only ungroups it. Not in it: grouped as a new link would be.
    entry.placement = t.groupId >= 0 && titles.get(t.groupId) === titleFor(p)
      ? { windowId: t.windowId, groupId: t.groupId, joined: true }
      : await mark(entry, links);
    links = [...links, entry];
    taken.add(t.id);
    pending = pending.filter((q) => q !== p);
    matched.push(entry);
  };
  if (only) {
    // The human chose this tab for this link (the popup).
    const p = pending.find((q) => pendingKey(q) === only.key);
    const t = tabs.find((x) => x.id === only.chromeTabId);
    if (!p) throw new Error('That link is no longer waiting for its tab.');
    if (!t || taken.has(t.id)) throw new Error('This tab is already linked.');
    // Their choice of tab, so theirs to close.
    await adopt({ ...p, agentOpened: undefined }, t);
    pending = pending.filter((q) => q !== p);
  } else if (restart) {
    for (let again = true; again; ) {
      again = false;
      const candidates = new Map(pending.map((p) => {
        let c = tabs.filter((t) => !taken.has(t.id) && tabUrl(t) === p.url);
        if (c.length > 1) c = c.filter((t) => titles.get(t.groupId) === titleFor(p));
        return [p, c];
      }));
      for (const [p, c] of candidates) {
        if (c.length !== 1 || [...candidates].some(([q, d]) => q !== p && d.includes(c[0]))) continue;
        await adopt(p, c[0]);
        again = true;
        break;
      }
    }
  }
  if (fresh || expired || matched.length) await chrome.storage.local.set({ pendingLinks: pending });
  if (expired) await sweepOrphans(links, pending);
  return { links, changed: changed || matched.length > 0, matched, expired };
}

/** Links that came back after the session's `hello` went out reach maiTerm by connecting again:
 *  `hello` gives a link back its handle without telling its agent it is new. Dropping the socket
 *  ends every command on it in maiTerm, so it waits while one runs or an upload is on its way. */
function reannounce(matched) {
  for (const host of new Set(matched.map((l) => l.host))) {
    const ws = conns.get(host)?.ws;
    // No socket yet: the connection on its way reads the links after this write.
    if (!ws) continue;
    ws.reannounce = true;
    maybeReannounce(host);
  }
}
/** maiTerm gives up on a command after 30 s, so a frame running longer than this is one it no
 *  longer waits for (an eval of a promise that never settles would otherwise hold a reconnect back
 *  for good). Each frame counts from its OWN start, so one arriving during the wait is never cut. */
const REANNOUNCE_WAIT_MS = 35000;

/** Held for the socket it was asked on: a socket that closed and came back meanwhile announced
 *  everything in its own `hello`. Waits while a frame maiTerm may still be waiting on is running,
 *  or an upload's pieces are still arriving, and looks again every few seconds. */
function maybeReannounce(host) {
  const c = conns.get(host);
  const ws = c.ws;
  if (!ws?.reannounce) return;
  const now = Date.now();
  const busy = [...(ws.frames ?? [])].some((f) => now - f.at < REANNOUNCE_WAIT_MS)
    || [...uploads.values()].some((u) => now - u.at < REANNOUNCE_WAIT_MS);
  if (busy) {
    clearTimeout(ws.reannounceTimer);
    ws.reannounceTimer = setTimeout(() => maybeReannounce(host), 5000);
    return;
  }
  ws.reannounce = false;
  clearTimeout(ws.reannounceTimer);
  dropSocket(host, ws);
  connect(host).catch(() => {});
}

/** Expire waiting links (the alarm), or link one back onto the tab the human chose (`only`). */
async function retryPending(opts = {}) {
  let matched = [];
  await mutateLinks(async (links) => {
    const r = await adoptRestored(links, opts);
    matched = r.matched;
    return r.changed ? r.links : null;
  });
  reannounce(matched);
}

// ── connections ─────────────────────────────────────────────────────────────

function dropSocket(host, ws, nextStatus = 'disconnected') {
  const c = conns.get(host);
  if (c.ws !== ws) return;
  c.ws = undefined;
  c.syncing = false;
  if (c.status !== 'refused') c.status = nextStatus;
  for (const p of c.pending.values()) p.reject(new Error('disconnected'));
  c.pending.clear();
  try {
    if (ws.readyState === WebSocket.CONNECTING || ws.readyState === WebSocket.OPEN) ws.close();
  } catch {
    // already closed
  }
}

function request(host, method, params, timeoutMs = 10000) {
  const c = conns.get(host);
  if (c.status !== 'connected' || !c.ws || c.ws.readyState !== WebSocket.OPEN) {
    return Promise.reject(new Error('not connected'));
  }
  const ws = c.ws;
  const id = c.nextId++;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      if (c.pending.delete(id)) reject(new Error('maiTerm did not answer'));
    }, timeoutMs);
    c.pending.set(id, {
      resolve: (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      reject: (e) => {
        clearTimeout(timer);
        reject(e);
      },
    });
    try {
      ws.send(JSON.stringify({ id, method, params }));
    } catch (e) {
      clearTimeout(timer);
      c.pending.delete(id);
      dropSocket(host, ws);
      reject(e);
    }
  });
}

async function connect(host) {
  const c = conns.get(host);
  if (c.ws && (c.ws.readyState === WebSocket.CONNECTING || c.ws.readyState === WebSocket.OPEN)) return;
  if (c.status === 'connecting') return;
  c.status = 'connecting';

  let disc;
  try {
    disc = await chrome.runtime.sendNativeMessage(host, { type: 'discover', version: VERSION });
  } catch (e) {
    // "Specified native messaging host not found": that maiTerm build never installed its host.
    c.status = 'not_installed';
    c.error = String(e?.message ?? e);
    return;
  }
  if (!disc?.ok) {
    c.status = 'not_running';
    c.error = disc?.error ?? 'maiTerm is not running';
    return;
  }

  // Prune dead Chrome tabs BEFORE opening the WebSocket so Rust's 5 s `HELLO_TIMEOUT` is never
  // consumed by storage reconciliation or another host's queue.
  await pruneDeadLinks().catch(() => {});

  let ws;
  try {
    ws = new WebSocket(`ws://127.0.0.1:${disc.port}/browser-link`);
  } catch (e) {
    c.status = 'disconnected';
    c.error = String(e?.message ?? e);
    return;
  }
  c.ws = ws;
  const connectTimer = setTimeout(() => {
    if (c.ws === ws && c.status !== 'connected') dropSocket(host, ws);
  }, 10000);

  ws.onopen = async () => {
    // Filter stored links against live Chrome tabs without waiting on `linksQueue` so `hello`
    // always goes out well within Rust's 5 s `HELLO_TIMEOUT`.
    const open = await chrome.tabs
      .query({})
      .then((tabs) => new Set(tabs.map((t) => t.id)), () => null);
    if (c.ws !== ws || ws.readyState !== WebSocket.OPEN) return;
    const links = (await getLinks()).filter((l) => l.host === host && (!open || open.has(l.chromeTabId)));
    // What this `hello` announces: a link that comes back after it (a restored tab) isn't in it,
    // and must not be taken for one maiTerm refused.
    const sent = new Set(links.map((l) => l.chromeTabId));
    const handleFloors = await handleFloorsFor(host);
    const sharedHandleFloor = handleFloors['@shared'];
    const tabRequests = await getTabRequests();
    delete handleFloors['@shared'];
    const clientId = await getClientId().catch(() => undefined);
    if (c.ws !== ws || ws.readyState !== WebSocket.OPEN) return;
    const id = c.nextId++;
    c.pending.set(id, {
      resolve: async (r) => {
        clearTimeout(connectTimer);
        if (c.ws !== ws) return;
        c.status = 'connected';
        c.syncing = true;
        c.instance = r.instance;
        c.error = undefined;
        // A maiTerm from before several tabs per agent (3.11.0) sends no `handles`: to it a link
        // REPLACES the agent's tab, so nothing may join (a sign-in popup would take the human's).
        c.several = 'handles' in r;
        c.sharedLinks = r.sharedLinks === true;
        // A switch flipped while `hello` was in flight was skipped (not connected yet): send it now.
        getTabRequests().then((now) => {
          if (c.ws === ws && (now.find !== tabRequests.find || now.newTab !== tabRequests.newTab)) {
            request(host, 'settings', { tabRequests: now }, 2000).catch(() => {});
          }
        }, () => {});
        // Links maiTerm didn't take back (their tab closed meanwhile) are gone; the rest carry
        // the handle maiTerm kept or gave them.
        const accepted = new Set(r.accepted ?? []);
        const handles = r.handles ?? {};
        try {
          await mutateLinks(async (all) => {
            // Replaced meanwhile (a restored link reconnects): the next `hello` reconciles.
            if (c.ws !== ws) return null;
            const kept = all.filter((l) => l.host !== host || accepted.has(l.chromeTabId) || !sent.has(l.chromeTabId));
            for (const l of all.filter((l) => !kept.includes(l))) {
              await detach(l.chromeTabId);
              await unmark(l);
            }
            // If a Chrome tab closed while `hello` was in flight, maiTerm accepted it before hearing
            // `unlink`: reconcile by telling maiTerm it is gone (ws.send runs synchronously in FIFO order).
            const keptForHost = new Set(kept.filter((l) => l.host === host).map((l) => l.chromeTabId));
            for (const chromeTabId of accepted) {
              if (!keptForHost.has(chromeTabId)) {
                request(host, 'unlink', { chromeTabId, reason: 'closed' }, 2000).catch(() => {});
              }
            }
            for (const l of kept) if (l.host === host) l.handle = handles[l.chromeTabId] ?? l.handle;
            return kept;
          });
        } finally {
          if (c.ws === ws) c.syncing = false;
        }
      },
      reject: (e) => {
        clearTimeout(connectTimer);
        if (c.ws !== ws) return;
        c.status = 'refused';
        c.error = String(e?.message ?? e);
        dropSocket(host, ws, 'refused');
      },
    });
    try {
      ws.send(
        JSON.stringify({
          id,
          method: 'hello',
          params: {
            token: disc.token,
            protocol: PROTOCOL,
            version: VERSION,
            browser: browserName(),
            clientId,
            links: links.map(({ scope, targetId, maitermTabId, chromeTabId, handle, openedBy, agentOpened, title, url, purpose }) =>
              ({ scope, targetId, maitermTabId, chromeTabId, handle, openedBy, agentOpened, title, url, purpose })),
            sharedHandleFloor,
            handleFloors,
            // The popup's switches (§4.2): also says this extension can be asked to find tabs.
            tabRequests,
            // It can be asked to close tabs (§4.4).
            closeTabs: true,
          },
        }),
      );
    } catch {
      clearTimeout(connectTimer);
      c.pending.delete(id);
      dropSocket(host, ws);
    }
  };
  ws.onmessage = (ev) => {
    // Each running frame's start, so a reconnect for a restored link never cuts off a command
    // maiTerm is waiting on.
    // Its own token: two frames can start in the same millisecond.
    const frame = { at: Date.now() };
    (ws.frames ??= new Set()).add(frame);
    onFrame(host, ev.data, ws).finally(() => {
      ws.frames.delete(frame);
      maybeReannounce(host);
    });
  };
  ws.onclose = () => {
    clearTimeout(connectTimer);
    dropSocket(host, ws);
  };
  ws.onerror = () => {};
}

// Never interleave two agents' input in the same page. A queued action could land on
// a different page after navigation, so ask the second caller to check the page again.
const busySharedTabs = new Set();

/** uploadId → {tabId, at, parts: [[base64 piece…] per file], bytes}. maiTerm sends a file's
 *  pieces, then `upload`, which takes them. One left behind (maiTerm gave up between the two) is
 *  dropped after UPLOAD_KEEP_MS, and the whole stash is capped so a stuck one can't grow. */
const uploads = new Map();
const UPLOAD_KEEP_MS = 120000;
const UPLOAD_STASH_MAX = 96 * 1024 * 1024;

function stashUploadChunk(tabId, { uploadId, file, data }) {
  const now = Date.now();
  for (const [id, u] of uploads) if (now - u.at > UPLOAD_KEEP_MS) uploads.delete(id);
  if (typeof uploadId !== 'string' || !Number.isInteger(file) || file < 0 || file > 100 || typeof data !== 'string') return 'A malformed upload piece.';
  const held = [...uploads.values()].reduce((n, u) => n + u.bytes, 0);
  if (held + data.length > UPLOAD_STASH_MAX) return 'Too much upload data is waiting in the browser: try again in a couple of minutes.';
  const u = uploads.get(uploadId) ?? { tabId, at: now, parts: [], bytes: 0 };
  if (u.tabId !== tabId) return 'That upload belongs to another tab.';
  (u.parts[file] ??= []).push(data);
  u.bytes += data.length;
  u.at = now;
  if (!uploads.has(uploadId)) {
    uploads.set(uploadId, u);
    // maiTerm gave up between the pieces and `upload` (a timeout, maiTerm quit): let it go.
    const drop = () => {
      const left = uploads.get(uploadId);
      if (!left) return;
      if (Date.now() - left.at >= UPLOAD_KEEP_MS) uploads.delete(uploadId);
      else setTimeout(drop, UPLOAD_KEEP_MS - (Date.now() - left.at));
    };
    setTimeout(drop, UPLOAD_KEEP_MS);
  }
  return null;
}

function takeUpload(tabId, uploadId) {
  const u = uploads.get(uploadId);
  uploads.delete(uploadId);
  if (!u || u.tabId !== tabId) return null;
  // A file with no pieces is an empty one.
  return Array.from(u.parts, (p) => p ?? []);
}

async function onFrame(host, raw, ws) {
  const c = conns.get(host);
  let msg;
  try {
    msg = JSON.parse(raw);
  } catch {
    return;
  }
  if (!msg.method) {
    const p = c.pending.get(msg.id);
    if (!p) return;
    c.pending.delete(msg.id);
    if (msg.error != null) p.reject(new Error(msg.error));
    else p.resolve(msg.result);
    return;
  }
  // On the socket the command came on: maiTerm forgot it with that socket, and a stray frame on a
  // new socket before its `hello` would make maiTerm close it.
  const reply = (body) => ws.readyState === WebSocket.OPEN && ws.send(JSON.stringify({ id: msg.id, ...body }));
  if (msg.method === 'command') {
    const { chromeTabId, action } = msg.params ?? {};
    let { args } = msg.params ?? {};
    // maiTerm only relays for a link, but the link must be OURS and still to this instance.
    // Wait for `linksQueue` so an in-flight `link()` finishes writing storage before we check.
    const link = (await readLinksQueued()).find((l) => l.host === host && l.chromeTabId === chromeTabId);
    if (!link) {
      return reply({ error: 'That Chrome tab is no longer linked.', deadTab: true });
    }
    if (msg.params.handle && (msg.params.handle !== link.handle || msg.params.scope !== (link.scope ?? 'tab')
        || msg.params.targetId !== (link.targetId ?? link.maitermTabId))) {
      return reply({ error: 'This link changed. Check browserStatus again.' });
    }
    // The human, from maiTerm: show me that tab. Not an agent action, and needs no debugger.
    // Everything else waits for the human's Resume: uploadChunk and a chrome:// navigate need no
    // debugger either, but are the agent working in their browser all the same.
    if (action !== 'reveal' && (await isPaused())) return reply({ error: PAUSED });
    if (action === 'reveal') {
      try {
        const t = await chrome.tabs.update(chromeTabId, { active: true });
        await chrome.windows.update(t.windowId, { focused: true });
        return reply({ result: { ok: true } });
      } catch (e) {
        if (isDeadTabError(e)) {
          if (!(await isTabOpen(chromeTabId))) {
            forget(chromeTabId);
            agentActed.delete(chromeTabId);
            agentActing.delete(chromeTabId);
            await unlinkChromeTab(chromeTabId, 'closed');
            return reply({ error: 'That Chrome tab is no longer open and has been unlinked.', deadTab: true });
          }
          return reply({ error: String(e?.message ?? e), deadTab: false });
        }
        return reply({ error: String(e?.message ?? e) });
      }
    }
    // A file on its way to `upload`, in pieces (one WebSocket frame each), kept here until it is
    // used. Needs no debugger.
    if (action === 'uploadChunk') {
      const err = stashUploadChunk(chromeTabId, args ?? {});
      return reply(err ? { error: err } : { result: { ok: true } });
    }
    if (action === 'upload') {
      const parts = takeUpload(chromeTabId, args?.uploadId);
      if (!parts) return reply({ error: 'The files for that upload never arrived in the browser: ask again.' });
      args = { ...args, parts };
    }
    // Only a tab the agent opened itself: in the human's, the unsaved changes may be theirs.
    if (args?.discard_changes && !ownTab(link, { id: link.maitermTabId })) return reply({ error: 'discard_changes works only in a tab you opened yourself and your human hasn’t used since, and this isn’t one: nothing was loaded. If the page has unsaved changes, ask your human what to do with them.' });
    const shared = link.targetId != null;
    if (shared && busySharedTabs.has(chromeTabId)) {
      return reply({ error: 'This shared tab is busy. Check the page again before retrying.' });
    }
    if (shared) busySharedTabs.add(chromeTabId);
    const acts = OPENING_ACTIONS.has(action);
    // Its own token: two actions can start in the same millisecond, and one ending must not end both.
    const started = { at: Date.now() };
    let dead = false;
    if (acts) agentActing.set(chromeTabId, [...(agentActing.get(chromeTabId) ?? []), started]);
    try {
      // Before the action, so the human sees it happen. Inside the try: the shared tab's busy
      // mark is cleared in its finally whatever happens here.
      if (FOCUS_ACTIONS.has(action) && (await getFocus()).onActivity) await bringToFront(chromeTabId);
      // Counted from when the action really starts: attaching can take seconds (another extension's frame).
      reply({
        result: await runAction(chromeTabId, action, args ?? {}, () => {
          started.at = Date.now();
          if (PRESSING_ACTIONS.has(action)) agentPressed.set(chromeTabId, started.at);
        }),
      });
    } catch (e) {
      if (isDeadTabError(e)) {
        if (!(await isTabOpen(chromeTabId))) {
          dead = true;
          forget(chromeTabId);
          agentActed.delete(chromeTabId);
          agentActing.delete(chromeTabId);
          await unlinkChromeTab(chromeTabId, 'closed');
          reply({ error: 'That Chrome tab is no longer open and has been unlinked.', deadTab: true });
        } else {
          reply({ error: String(e?.message ?? e), deadTab: false });
        }
      } else if (e?.isPageException) {
        reply({ error: String(e?.message ?? e), deadTab: false });
      } else {
        reply({ error: String(e?.message ?? e) });
      }
    } finally {
      if (shared) busySharedTabs.delete(chromeTabId);
      if (acts) {
        const left = (agentActing.get(chromeTabId) ?? []).filter((t) => t !== started);
        if (left.length) agentActing.set(chromeTabId, left);
        else agentActing.delete(chromeTabId);
        if (!dead) agentActed.set(chromeTabId, Math.max(agentActed.get(chromeTabId) ?? 0, started.at));
      }
    }
  } else if (msg.method === 'findTabs' || msg.method === 'linkTabs' || msg.method === 'closeTabs') {
    // maiTerm asking on an agent's behalf (§4.2): never while paused, and only as the switches allow.
    if (await isPaused()) return reply({ error: PAUSED });
    try {
      if (msg.method === 'findTabs') {
        if (!(await getTabRequests()).find) {
          return reply({ error: 'Your human has turned off agents finding their tabs, in the maiTerm extension’s popup.' });
        }
        return reply({ result: await findTabs(host, msg.params ?? {}) });
      }
      if (msg.method === 'closeTabs') return reply({ result: await closeTabs(host, msg.params ?? {}) });
      return reply({ result: await linkTabs(host, msg.params ?? {}) });
    } catch (e) {
      return reply({ error: String(e?.message ?? e) });
    }
  } else if (msg.method === 'unlinked') {
    const { chromeTabId } = msg.params ?? {};
    await mutateLinks(async (links) => {
      const gone = links.filter((l) => l.host === host && l.chromeTabId === chromeTabId);
      if (!gone.length) return null;
      await detach(chromeTabId);
      for (const l of gone) await unmark(l);
      return links.filter((l) => !gone.includes(l));
    });
  } else if (msg.method === 'relinked') {
    // Its maiTerm tab was reloaded under a new id, renamed, or moved to another workspace: the
    // link follows it, and so does its group's title. (maiTerm before 0.2.5's sends no workspace.)
    const { chromeTabId, scope = 'tab', targetId, maitermTabId, maitermTabName, maitermWorkspaceName } = msg.params ?? {};
    await mutateLinks(async (links) => {
      const l = links.find((x) => x.host === host && x.chromeTabId === chromeTabId);
      if (!l || (l.scope ?? 'tab') !== scope) return null;
      if (scope !== 'tab') {
        if (l.targetId !== targetId) return null;
        l.maitermTabName = maitermTabName ?? l.maitermTabName;
        await retitle(l);
        return links;
      }
      // Its handle floor moves with it (inside the queue: setLinks writes the same key).
      const { handleFloors = {} } = await chrome.storage.local.get('handleFloors');
      const from = `${host} ${l.maitermTabId}`;
      const to = `${host} ${maitermTabId}`;
      if (handleFloors[from] != null) {
        handleFloors[to] = Math.max(handleFloors[from], handleFloors[to] ?? 0);
        await chrome.storage.local.set({ handleFloors });
      }
      l.maitermTabId = maitermTabId;
      if (maitermTabName) l.maitermTabName = maitermTabName;
      if (typeof maitermWorkspaceName === 'string') l.maitermWorkspaceName = maitermWorkspaceName;
      await retitle(l);
      return links;
    });
  }
}

async function ensureConnected() {
  await Promise.all(HOSTS.map((h) => connect(h).catch(() => {})));
}

// Keep the worker (and the sockets) alive: Chrome 116+ counts WebSocket traffic as activity.
// If a ping times out or fails, tear down the stale socket and reconnect so the browser never
// thinks it is connected while maiTerm has dropped or restarted.
setInterval(() => {
  for (const h of HOSTS) {
    const c = conns.get(h);
    const ws = c.ws;
    if (c.status === 'connected' && ws) {
      request(h, 'ping').catch(() => {
        if (c.ws === ws) {
          dropSocket(h, ws);
          connect(h).catch(() => {});
        }
      });
    }
  }
}, PING_MS);

chrome.alarms.create('reconnect', { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener((a) => {
  if (a.name === 'reconnect') {
    pruneDeadLinks().catch(() => {});
    retryPending().catch(() => {});
    // A reconnect held back by an upload whose files never came is let go here.
    for (const h of HOSTS) maybeReannounce(h);
    mutateLinks(async () => {
      await noteOpenTabs();
      return null;
    }).catch(() => {});
    ensureConnected();
  }
});
chrome.runtime.onStartup.addListener(ensureConnected);
chrome.runtime.onInstalled.addListener(ensureConnected);
ensureConnected();
// Take back links whose tabs Chrome restored, prune dead Chrome tabs, and sweep groups our links
// no longer own (§1.8). In the queue, and queued before `connect` prunes, so the first `hello`
// carries the links that came back; and a link being made right now isn't swept before its
// placement is stored.
mutateLinks(async (links) => {
  const adopted = await adoptRestored(links, { fresh: await freshSession() });
  const next = await filterLiveLinks(adopted.links);
  const now = next ?? adopted.links;
  // Before the sweep: it takes a group whose id our links don't know for one no link owns.
  const gathered = await gather(now).catch(() => false);
  await sweepOrphans(now, await getPending());
  return adopted.changed || next || gathered ? now : null;
}).catch(() => {});

// ── linking (only from the popup: the human's click) ────────────────────────

/** Unlink a Chrome tab. `reason` tells its agent why: unlinked | closed | agent_closed (it asked, and
 *  is told by the answer) | cancelled | moved. */
async function unlinkChromeTab(chromeTabId, reason = 'unlinked') {
  let pendingUnlinks = [];
  await mutateLinks(async (links) => {
    const gone = links.filter((l) => l.chromeTabId === chromeTabId);
    if (!gone.length) return null;
    // Send synchronously while inside `linksQueue` so FIFO order ahead of any later `link` is
    // preserved, without blocking `linksQueue` on a half-open socket timeout.
    pendingUnlinks = gone.map((l) => request(l.host, 'unlink', { chromeTabId, reason }, 2000).catch(() => {}));
    await detach(chromeTabId);
    for (const l of gone) await unmark(l);
    return links.filter((l) => l.chromeTabId !== chromeTabId);
  });
  if (reason === 'unlinked' && pendingUnlinks.length) {
    await Promise.all(pendingUnlinks);
  }
}

/** The human wrote what a linked tab is for (the popup). Its agent is told. */
async function setPurpose(chromeTabId, text) {
  const purpose = String(text ?? '').replace(/\s+/g, ' ').trim().slice(0, PURPOSE_MAX);
  let pending = [];
  await mutateLinks(async (links) => {
    const mine = links.filter((l) => l.chromeTabId === chromeTabId);
    if (!mine.length) throw new Error('That tab is no longer linked.');
    for (const l of mine) {
      l.purpose = purpose;
      // A maiTerm from before purpose notes doesn't know the method: the note stays here only.
      pending.push(request(l.host, 'purpose', { chromeTabId, purpose }, 2000).catch(() => {}));
    }
    return links;
  });
  if (pending.length) await Promise.all(pending);
}
const PURPOSE_MAX = 200;

/** A shared link never sends a maitermTabId. An older app must reject it on reconnect. Resolves
 *  to the link made (null when an opener's tab was already linked). */
async function link(host, target, chromeTab, openerChromeTabId, { onlyIfFree = false, fromPopup = false, agentOpened = false } = {}) {
  const scope = target.scope ?? 'tab';
  // A shared tab has no one agent that may close it by itself (§4.4).
  const own = agentOpened && scope === 'tab';
  const address = scope === 'tab' ? { scope, maitermTabId: target.id } : { scope, targetId: target.id };
  let made = null;
  // Inside the queue, so a frame from maiTerm about this tab (queued behind the reply) applies
  // after the new link is written, not over it.
  await mutateLinks(async (all) => {
    if (scope !== 'tab' && !conns.get(host)?.sharedLinks) throw new Error('Update maiTerm to share tabs.');
    const previous = all.filter((l) => l.chromeTabId === chromeTab.id);
    if (openerChromeTabId != null && previous.length) return null;
    // An agent's approved request: a tab linked to anyone meanwhile is theirs, never moved.
    if (onlyIfFree && previous.length) throw new Error('the tab was linked to someone else meanwhile');
    // What the human said the tab is for describes the tab, so it stays with it through a move.
    const purpose = previous.find((l) => l.purpose)?.purpose ?? '';
    const r = await request(host, 'link', {
      ...address,
      chromeTabId: chromeTab.id,
      title: chromeTab.title ?? '',
      url: chromeTab.url ?? '',
      purpose,
      ...(openerChromeTabId != null ? { openerChromeTabId } : {}),
      ...(own ? { agentOpened: true } : {}),
    });
    // This maiTerm already moved the tab on its side; another maiTerm holding it is told.
    // Relinked or moved to another agent: a wait still running for the old link ends.
    if (previous.length) release(chromeTab.id);
    for (const l of previous) {
      if (l.host !== host) request(l.host, 'unlink', { chromeTabId: l.chromeTabId, reason: 'moved' }, 2000).catch(() => {});
    }
    const opener = all.find((l) => l.chromeTabId === openerChromeTabId);
    const rest = all.filter((l) => !previous.includes(l));
    const entry = {
      host,
      ...address,
      maitermTabName: target.name,
      // Private groups also show the workspace name (marker.js).
      maitermWorkspaceName: target.workspace,
      chromeTabId: chromeTab.id,
      handle: r?.handle ?? '',
      openedBy: opener?.handle,
      ...(own ? { agentOpened: true } : {}),
      title: chromeTab.title ?? '',
      url: chromeTab.url ?? '',
      purpose,
    };
    // Into its agent's tab group. A relink or a move between agents carries where the human had
    // it, as long as the tab is still where we put it (`mark` checks), so the final unlink puts it
    // back there.
    const carried = previous.find((l) => l.placement)?.placement;
    entry.placement = await mark(entry, rest, carried);
    made = entry;
    return [...rest, entry];
  });
  // Not the popup's own link: the human is on that tab already, and raising its window (the popup
  // is a window of its own on some systems) could close the popup before they write its purpose.
  if (made && !fromPopup && (await getFocus()).onLink) await bringToFront(made.chromeTabId);
  return made;
}

// ── tabs a linked page opens ────────────────────────────────────────────────
// A sign-in popup or a page an agent opened inherits the exact destination of its opener.
// it comes from a page the human already handed over, and the flow can't finish without it. A tab
// the HUMAN opens from a linked page (a middle-click while the agent is idle) stays theirs: it
// joins only when it is a popup window, or the agent acted on the opener in the last few seconds.

/** Actions that can make a page open a tab. Reading (console, network, snapshot, screenshot)
 *  can't, so it never counts: an agent polling the console must not sweep up the tabs the human
 *  opens from that page. */
const OPENING_ACTIONS = new Set(['click', 'type', 'press', 'navigate', 'eval', 'upload']);
/** chromeTabId → the opening actions running on it now ({at: start time}). An action counts for
 *  OPENING_WINDOW_MS from its START, running or done: Chrome lets a page open a tab only within
 *  5 s of a user action (transient activation), and actions now run on while the page settles (up
 *  to ~20 s), long enough to sweep up a tab the human opens meanwhile. An eval awaiting a promise
 *  that never settles is bounded the same way. */
const agentActing = new Map();
const OPENING_WINDOW_MS = 5000;
const ACTING_MAX_MS = OPENING_WINDOW_MS;
/** chromeTabId → when the last opening action on it STARTED, kept once it has finished. */
const agentActed = new Map();
const AGENT_OPENED_MS = OPENING_WINDOW_MS;
/** chromeTabId → when the agent last clicked or pressed a key there. A tab JOINS on the wider rule
 *  above, where a mistake is cheap. It becomes the agent's to close without asking (§4.4) only right
 *  after one of these: the human can open a tab from the same page too, and Chrome doesn't say who did. */
const agentPressed = new Map();
const PRESSING_ACTIONS = new Set(['click', 'press']);
const AGENT_OWNS_MS = 2000;

// The tab that really opened it. `tabs.onCreated`'s openerTabId can't be used: when a BACKGROUND
// tab opens one (the usual case, an agent working in a tab the human isn't looking at), Chrome
// reports the tab in FRONT as the opener. webNavigation names the source page itself.
chrome.webNavigation.onCreatedNavigationTarget.addListener(async ({ sourceTabId, tabId }) => {
  const opener = (await getLinks()).find((l) => l.chromeTabId === sourceTabId);
  if (!opener) return;
  const now = Date.now();
  const acting = (agentActing.get(sourceTabId) ?? []).some((a) => now - a.at < ACTING_MAX_MS);
  const own = now - (agentPressed.get(sourceTabId) ?? 0) < AGENT_OWNS_MS;
  const recent = acting || now - (agentActed.get(sourceTabId) ?? 0) < AGENT_OPENED_MS;
  const tab = await chrome.tabs.get(tabId).catch(() => null);
  if (!tab) return;
  const win = await chrome.windows.get(tab.windowId).catch(() => null);
  if (!recent && win?.type !== 'popup') return; // the human's own; the group guard below releases it
  // Chrome may have woken this worker for the event itself, before its socket to maiTerm is open.
  await connect(opener.host).catch(() => {});
  for (let i = 0; i < 20 && conns.get(opener.host).status !== 'connected'; i++) await new Promise((r) => setTimeout(r, 100));
  if (!conns.get(opener.host).several) return;
  const target = {
    scope: opener.scope,
    id: opener.targetId ?? opener.maitermTabId,
    name: opener.maitermTabName,
    workspace: opener.maitermWorkspaceName,
  };
  // One the agent's click didn't clearly cause joins, but isn't its to close.
  await link(opener.host, target, tab, sourceTabId, { agentOpened: own }).catch(() => {});
});

// A tab that ends up in one of our groups without being linked to it (Chrome groups a tab opened
// from a grouped tab with it; "New tab to the right" too) would read as the agent's: take it out.
// After a moment, so a tab about to join its opener's agent isn't released first.
function guardGroup(tabId) {
  // In the queue: a join stores its link only when `link()` finishes, and a check outside it could
  // read the list just before that and release a tab that is joining.
  setTimeout(() => {
    mutateLinks(async (links) => {
      if (links.some((l) => l.chromeTabId === tabId)) return null;
      // A restored tab whose link is still waiting for it: its group is how it is recognised.
      const t = await chrome.tabs.get(tabId).catch(() => null);
      if (t && (await getPending()).some((p) => p.url === tabUrl(t))) return null;
      await releaseIfOurs({ id: tabId }, links);
      return null;
    }).catch(() => {});
  }, 600);
}
chrome.tabs.onUpdated.addListener((tabId, change) => {
  if (change.groupId != null && change.groupId >= 0) guardGroup(tabId);
});
// A tab Chrome CREATES inside a group never reports a change to it.
chrome.tabs.onCreated.addListener((tab) => {
  if (tab.groupId >= 0) guardGroup(tab.id);
});

// The human moved tabs to another window: a linked one joins its agent's group there. A group
// arrives tab by tab, so once they are all in; and Chrome lets nothing be regrouped until the human
// lets go, so it is asked again while they hold it.
/** Chrome tab id → the window it was taken from: a drag's first, whatever it passes through. */
const arrived = new Map();
const takenFrom = new Map();
let gatherTimer;
const GATHER_MS = 400;
const HELD_MAX_MS = 60_000;
function gatherSoon(since = Date.now()) {
  clearTimeout(gatherTimer);
  gatherTimer = setTimeout(() => {
    let ids = new Map();
    mutateLinks(async (links) => {
      // Taken now, not when done: a tab that moves again meanwhile is a new arrival for the next pass.
      ids = new Map([...arrived].filter(([id]) => links.some((l) => l.chromeTabId === id)));
      arrived.clear();
      return ids.size && (await gather(links, ids)) ? links : null;
    }).catch((e) => {
      if (!heldByHuman(e) || Date.now() - since >= HELD_MAX_MS) return;
      ids.forEach((from, id) => arrived.set(id, from));
      gatherSoon(since);
    });
  }, GATHER_MS);
}
chrome.tabs.onDetached.addListener((tabId, { oldWindowId }) => takenFrom.set(tabId, oldWindowId));
chrome.tabs.onAttached.addListener((tabId) => {
  if (!arrived.has(tabId)) arrived.set(tabId, takenFrom.get(tabId));
  takenFrom.delete(tabId);
  gatherSoon();
});

chrome.tabs.onRemoved.addListener((tabId) => {
  arrived.delete(tabId);
  takenFrom.delete(tabId);
  forget(tabId);
  agentActed.delete(tabId);
  agentActing.delete(tabId);
  agentPressed.delete(tabId);
  unlinkChromeTab(tabId, closingForAgent.has(tabId) ? 'agent_closed' : 'closed');
});

// Chrome swaps a tab's id on prerender/instant navigation without firing `tabs.onRemoved`; drop
// the replaced id so it never lingers as a dead link ("No tab with id: ...").
chrome.tabs.onReplaced.addListener((_addedTabId, removedTabId) => {
  forget(removedTabId);
  agentActed.delete(removedTabId);
  agentActing.delete(removedTabId);
  agentPressed.delete(removedTabId);
  unlinkChromeTab(removedTabId, 'closed');
});

/** What only the human does to a tab: an address typed, a search, a bookmark. */
const HUMAN_LOADS = new Set(['typed', 'generated', 'keyword', 'keyword_generated', 'auto_bookmark']);
// They are using the agent's tab for something of their own: closing it needs their approval now.
function humanLoaded({ tabId, frameId, transitionType, transitionQualifiers }) {
  if (frameId !== 0 || !(HUMAN_LOADS.has(transitionType) || transitionQualifiers?.includes('from_address_bar'))) return;
  mutateLinks((links) => {
    const mine = links.filter((l) => l.chromeTabId === tabId && l.agentOpened);
    for (const l of mine) delete l.agentOpened;
    return mine.length ? links : null;
  }).catch(() => {});
}
chrome.webNavigation.onCommitted.addListener(humanLoaded);
// A typed address that only changes the #fragment: a one-page app's other page.
chrome.webNavigation.onReferenceFragmentUpdated.addListener(humanLoaded);

// Reconcile when a browser window closes in case any tab's `onRemoved` raced a worker wakeup.
chrome.windows.onRemoved.addListener(() => {
  pruneDeadLinks().catch(() => {});
});

chrome.tabs.onUpdated.addListener(async (tabId, change, tab) => {
  if (!('title' in change) && !('url' in change)) {
    if (change.status === 'complete') paintBadges(await getLinks());
    return;
  }
  await mutateLinks((links) => {
    const mine = links.filter((l) => l.chromeTabId === tabId);
    if (!mine.length) return null;
    for (const l of mine) {
      l.title = tab.title ?? l.title;
      l.url = tab.url ?? l.url;
      request(l.host, 'tabUpdated', { chromeTabId: tabId, title: l.title, url: l.url }).catch(() => {});
    }
    return links;
  });
});

// The human closed Chrome's "is debugging this browser" bar: agents pause until they press Resume,
// and the links and the record so far are kept (§1.4). Chrome sends this for every attached tab.
chrome.debugger.onDetach.addListener((source, reason) => {
  if (source.tabId == null) return;
  if (reason === 'canceled_by_user') {
    pause();
    forget(source.tabId, { keepLogs: true });
  } else {
    // Still linked (another extension's frame pushed us out, or the page's process was swapped):
    // the next action re-attaches, and the record so far is kept.
    forget(source.tabId, { keepLogs: true });
  }
});

// ── popup ───────────────────────────────────────────────────────────────────

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  (async () => {
    switch (msg?.type) {
      case 'state': {
        // Verify supposedly-connected sockets FIRST so any half-open socket is torn down within
        // 1.5 s (immediately rejecting stuck requests) before pruning or reconnecting.
        await Promise.all(
          HOSTS.map(async (h) => {
            const c = conns.get(h);
            const ws = c.ws;
            if (c.status === 'connected' && ws) {
              try {
                await request(h, 'ping', undefined, 1500);
              } catch {
                if (c.ws === ws) dropSocket(h, ws);
              }
            }
          }),
        );
        await pruneDeadLinks().catch(() => {});
        await ensureConnected();
        // Give a freshly opened localhost WebSocket a brief moment to finish `hello` and its
        // link reconciliation so the popup opens directly on the post-reconciliation state.
        for (let i = 0; i < 15 && HOSTS.some((h) => conns.get(h).status === 'connecting' || conns.get(h).syncing); i++) {
          await new Promise((r) => setTimeout(r, 50));
        }
        const instances = HOSTS.map((h) => {
          const c = conns.get(h);
          return { host: h, status: c.status, instance: c.instance, error: c.error };
        });
        const links = await readLinksQueued();
        return {
          instances,
          links,
          pending: (await getPending()).map((p) => ({ ...p, key: pendingKey(p) })),
          paused: await isPaused(),
          tabRequests: await getTabRequests(),
          focus: await getFocus(),
        };
      }
      case 'listTabs': {
        const out = [];
        for (const h of HOSTS) {
          const c = conns.get(h);
          if (c.status !== 'connected') continue;
          try {
            const r = await request(h, 'listTabs');
            out.push({ host: h, instance: c.instance, tabs: r.tabs ?? [], targets: c.sharedLinks ? r.targets : undefined, windows: r.windows ?? 1 });
          } catch (e) {
            out.push({ host: h, instance: c.instance, tabs: [], error: String(e?.message ?? e) });
          }
        }
        return { groups: out };
      }
      case 'link':
        await link(msg.host, msg.target, msg.chromeTab, undefined, { fromPopup: true });
        return { ok: true };
      case 'unlink':
        await unlinkChromeTab(msg.chromeTabId, msg.reason ?? 'unlinked');
        return { ok: true };
      case 'setPurpose':
        await setPurpose(msg.chromeTabId, msg.purpose);
        return { ok: true };
      case 'linkBack':
        // A link waiting since a restart, onto the tab the human says is its own.
        await retryPending({ only: { key: msg.key, chromeTabId: msg.chromeTabId } });
        return { ok: true };
      case 'setFocus':
        return { focus: await setFocus(msg.focus ?? {}) };
      case 'setTabRequests':
        return { tabRequests: await setTabRequests(msg.tabRequests ?? {}) };
      case 'resume':
        await resume();
        return { ok: true };
      case 'disconnectAll':
        await disconnectAll();
        return { ok: true };
      case 'forgetPending':
        await mutateLinks(async (links) => {
          const pending = await getPending();
          const left = pending.filter((p) => pendingKey(p) !== msg.key);
          await chrome.storage.local.set({ pendingLinks: left });
          await sweepOrphans(links, left);
          return null;
        });
        return { ok: true };
      default:
        return { error: 'unknown message' };
    }
  })().then(sendResponse, (e) => sendResponse({ error: String(e?.message ?? e) }));
  return true;
});
