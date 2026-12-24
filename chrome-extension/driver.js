// The DevTools Protocol side of the browser link (docs/browser-link.md §4): every action an
// agent can take on its linked tab, run through chrome.debugger. maiTerm only relays.

import { hush, clearPopups } from './popups.js';

const CDP_VERSION = '1.3';
const CONSOLE_KEEP = 200;
const NETWORK_KEEP = 300;
const BODY_MAX = 20000;
const LOAD_TIMEOUT_MS = 15000;

const attached = new Set();
/** tabId → console lines buffered since attach. */
const consoleBuf = new Map();
/** tabId → requestId → request, in arrival order (a Map keeps insertion order). */
const netLog = new Map();
/** tabId → the newest console message time recorded (ms), or when the agent cleared the buffer. */
const consoleLast = new Map();
/** tabId → console messages at or before this time are not recorded again. Set on a re-attach
 *  that kept the buffer: enabling Runtime and Log makes Chrome replay the page's stored messages. */
const consoleFloor = new Map();

/** tabId → requestId → {at, type}: requests in flight, for knowing when the page has settled. */
const inflight = new Map();
/** tabId → when the page last started or finished a request, or navigated (ms). */
const lastActivity = new Map();
/** tabId → when the top frame last navigated (ms). */
const lastNav = new Map();
/** Tabs whose link ended (unlinked, closed, or moved to another agent) since the last
 *  command for them: a wait still running must not attach to them again. */
const released = new Set();

const send = (tabId, method, params = {}) => chrome.debugger.sendCommand({ tabId }, method, params);

/** Chrome refuses to debug a tab holding another extension's frame, and detaches a session the
 *  moment one appears. In practice that is a password manager's autofill popup (1Password,
 *  Bitwarden…), shown while a field it can fill has focus: maiTerm takes it out of the page
 *  (popups.js), in the tab the human is looking at only after BLOCKED_HOW_LONG_MS. */
const OTHER_EXTENSION = /chrome-extension:\/\/ URL of different extension/i;
/** A command cut off by that, or sent after it. */
const CUT_OFF = /detached while handling command|debugger is not attached/i;
const BLOCKED_HOW_LONG_MS = 4000;
/** How much longer popups are taken out while they keep coming back. */
const CLEARING_MS = 2000;
const BLOCKED =
  "Another extension's frame is in this page, so Chrome won't let maiTerm in (it lets no extension debug a tab while one is there). " +
  "maiTerm takes a password manager's popup out by itself, but couldn't this one: it belongs to another kind of extension, or it keeps coming back. " +
  'Ask your human to dismiss it (Escape, or a click elsewhere on the page), then try again. A reload needs maiTerm in the page too, so it is no way round this.';
const BLOCKED_IN_USE =
  "Your human's password manager has something open in this tab that is theirs to finish, so maiTerm left it, and Chrome won't let maiTerm in while it is there. " +
  'Wait a little and try again; if it stays, ask them.';

/** Is the human on this tab: the front tab of the window that has the focus? */
async function humanOn(tabId) {
  try {
    const t = await chrome.tabs.get(tabId);
    return t.active && (await chrome.windows.get(t.windowId)).focused;
  } catch {
    return false;
  }
}

/** The human closed Chrome's debugging bar: nothing attaches until they press Resume, since an
 *  attach brings the bar straight back (background.js sets this, §1.4). */
let paused = false;
export function setPaused(v) {
  paused = v;
}
export const PAUSED =
  "Your human paused maiTerm in Chrome: they closed Chrome's debugging bar (often to share their screen). " +
  'The link is kept, but nothing can be done in their tabs until they press Resume in the maiTerm extension. ' +
  "Don't retry until they say they have resumed.";
function pausedError(text = PAUSED) {
  const e = new Error(text);
  e.paused = true;
  return e;
}

/** `patient`: {seen}, one object for one wait, which may be for something the human is doing (signing
 *  in). Once they have been on the tab during it, their password manager is left alone for the rest of
 *  it, since unlocking 1Password takes the focus to its own window. */
export async function ensureAttached(tabId, { patient = null } = {}) {
  if (paused) throw pausedError();
  if (attached.has(tabId)) return;
  for (const start = Date.now(); ; ) {
    try {
      await chrome.debugger.attach({ tabId }, CDP_VERSION);
      break;
    } catch (e) {
      const msg = String(e?.message ?? e);
      // Attached already (a service-worker restart forgot our Set): carry on.
      if (/already attached/i.test(msg)) break;
      if (!OTHER_EXTENSION.test(msg)) throw new Error(`Could not attach to the tab: ${msg}`);
      const waited = Date.now() - start;
      const here = await humanOn(tabId);
      if (patient && here) patient.seen = true;
      // Unlinked or paused meanwhile: the page is no longer ours to touch.
      if (released.has(tabId)) throw new Error('That Chrome tab is no longer linked.');
      if (paused) throw pausedError();
      // Theirs to use for a moment: it usually closes by itself when the field loses focus.
      if (!patient?.seen && (!here || waited > BLOCKED_HOW_LONG_MS)) {
        const { removed, busy } = await clearPopups(tabId);
        if (busy) throw new Error(BLOCKED_IN_USE);
        if (removed && waited < BLOCKED_HOW_LONG_MS + CLEARING_MS) continue;
      }
      if (waited > BLOCKED_HOW_LONG_MS) throw new Error(patient?.seen ? BLOCKED_IN_USE : BLOCKED);
      await sleep(400);
    }
  }
  // Unlinked while the attach was retrying (another extension's frame held it up for seconds): let
  // go at once, or Chrome's debugging bar stays on a tab nobody holds.
  if (released.has(tabId)) {
    await chrome.debugger.detach({ tabId }).catch(() => {});
    throw new Error('That Chrome tab is no longer linked.');
  }
  // Paused while the attach was in flight: let go, so the bar the human closed goes away again.
  if (paused) {
    await chrome.debugger.detach({ tabId }).catch(() => {});
    throw pausedError();
  }
  attached.add(tabId);
  // Whatever was in flight before this session will never report its end to it.
  inflight.set(tabId, new Map());
  if (consoleBuf.has(tabId)) {
    // Re-attached with the record kept (§4): skip the replay, and mark requests that were in
    // flight while detached, whose ends this session will never report.
    consoleFloor.set(tabId, consoleLast.get(tabId) ?? 0);
    for (const r of netLog.get(tabId)?.values() ?? []) {
      if (r.status == null && r.failed == null && r.ms == null) r.failed = 'unknown: maiTerm was detached from the tab while this was in flight';
    }
  } else {
    consoleBuf.set(tabId, []);
    consoleFloor.delete(tabId);
    consoleLast.delete(tabId);
  }
  if (!netLog.has(tabId)) netLog.set(tabId, new Map());
  await send(tabId, 'Runtime.enable');
  await send(tabId, 'Page.enable');
  await send(tabId, 'DOM.enable');
  await send(tabId, 'Network.enable');
  await send(tabId, 'Log.enable');
  // The agent usually works in a tab the human isn't looking at. Chrome delivers no mouse or key
  // input to a hidden page, and pauses its timers; focus emulation makes it behave as the
  // focused, visible tab (verified: clicks and keys land, visibilityState reads "visible").
  await send(tabId, 'Emulation.setFocusEmulationEnabled', { enabled: true });
}

// ── "Leave site?" (§4.4) ────────────────────────────────────────────────────
// A page with unsaved changes makes Chrome ask before it is closed, reloaded or left, in a dialog
// that freezes the browser until someone answers. Nothing an agent does may leave that up: while
// one of its actions runs, the dialog is answered the moment it opens (measured: on screen for
// 45 ms at most), and the page stays unless the loss was agreed to. So is one that opens within
// LEAVE_GRACE_MS of the action ending (a page that saves, then redirects). Chrome doesn't say who
// raised a dialog, so one the HUMAN raises in that time is answered "stay" too, and they close the tab
// again; at any other time it is theirs to answer.
const LEAVE_GRACE_MS = 5000;
/** maiTerm gives up on an action after 30 s. One still running then (an eval of a promise that never
 *  settles) must not go on answering the human's own dialogs. */
const LEAVE_MAX_MS = 30000;

/** tabId → the agent actions running there, or just ended: {discard, kept, asked}. */
const leaving = new Map();

/** Run `act` with any "Leave site?" on the tab answered: stay, or go when `discard`. `act` gets
 *  `asked`, a promise that resolves when a page was kept from leaving. Resolves to {result, kept}. */
async function answering(tabId, act, { discard = false } = {}) {
  let tell;
  const one = { discard, kept: false, asked: new Promise((resolve) => (tell = resolve)) };
  one.tell = tell;
  leaving.set(tabId, [...(leaving.get(tabId) ?? []), one]);
  const end = () => {
    const left = (leaving.get(tabId) ?? []).filter((x) => x !== one);
    if (left.length) leaving.set(tabId, left);
    else leaving.delete(tabId);
  };
  const cap = setTimeout(end, LEAVE_MAX_MS);
  try {
    const result = await act(one.asked);
    return { result, kept: one.kept };
  } finally {
    // What was agreed to was this action's leaving, nothing after it.
    one.discard = false;
    clearTimeout(cap);
    setTimeout(end, LEAVE_GRACE_MS);
  }
}

function answerLeave(tabId) {
  const now = leaving.get(tabId);
  if (!now) return;
  const accept = now.some((x) => x.discard);
  send(tabId, 'Page.handleJavaScriptDialog', { accept }).catch(() => {});
  if (accept) return;
  for (const x of now) {
    x.kept = true;
    x.tell();
  }
}

/** Would leaving this page ask first? Runs the page's own leave handlers, in the page and its
 *  same-site frames, without leaving. Chrome asks only once someone has used the page, so an
 *  untouched one isn't asked at all. A frame from another site can't be read: `answering`
 *  catches that one. */
const WOULD_ASK = `(() => {
  const ask = (w) => {
    let d = false;
    try {
      if (w.navigator.userActivation?.hasBeenActive) {
        const e = w.document.createEvent('BeforeUnloadEvent');
        e.initEvent('beforeunload', false, true);
        w.dispatchEvent(e);
        d = e.defaultPrevented || (e.returnValue !== '' && e.returnValue !== true);
      }
      for (let i = 0; i < w.frames.length; i++) d = ask(w.frames[i]) || d;
    } catch {}
    return d;
  };
  return ask(window);
})()`;
const PROBE_MS = 3000;
/** Attaching waits up to 4 s for another extension's frame to go, and for good on a hung page. */
const ATTACH_MS = 7000;

async function within(ms, promise) {
  let timer;
  const late = new Promise((_, reject) => (timer = setTimeout(reject, ms, new Error('the page is not responding'))));
  try {
    return await Promise.race([promise, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** Put to sleep by Chrome, or one of Chrome's own pages: nothing there to ask or to lose. */
const nothingToLose = (t) => t.discarded || !DEBUGGABLE(t.url);

function attachSoon(tabId) {
  released.delete(tabId);
  return within(ATTACH_MS, ensureAttached(tabId));
}

/** Does the tab hold unsaved changes? Throws when it can't be told. */
export async function hasUnsaved(tabId) {
  if (nothingToLose(await chrome.tabs.get(tabId))) return false;
  await attachSoon(tabId);
  const r = await within(PROBE_MS, send(tabId, 'Runtime.evaluate', { expression: WOULD_ASK, returnByValue: true }));
  return r.result?.value === true;
}

/** Close the tab, never leaving Chrome's dialog up. `discard`: the human agreed to lose its unsaved
 *  changes. Resolves to `closed`, `unsaved` (it stays), or `open` (it didn't go). */
export async function closeTab(tabId, { discard = false, removed }) {
  if (discard) {
    // Nothing to ask, but only the debugger can answer the dialog.
    if (!nothingToLose(await chrome.tabs.get(tabId))) await attachSoon(tabId);
  } else if (await hasUnsaved(tabId)) return 'unsaved';
  const { result } = await answering(tabId, async (asked) => {
    // `remove` stays pending while the dialog is open.
    chrome.tabs.remove(tabId).catch(() => {});
    let timer;
    const late = new Promise((resolve) => (timer = setTimeout(resolve, CLOSE_WAIT_MS, 'open')));
    const r = await Promise.race([removed.then(() => 'closed'), asked.then(() => 'unsaved'), late]);
    clearTimeout(timer);
    return r;
  }, { discard });
  return result;
}
const CLOSE_WAIT_MS = 4000;

/** The link ended or moved to another agent without the tab being detached: a wait running for
 *  the old link ends instead of reporting the page to an agent that no longer holds it. */
export function release(tabId) {
  released.add(tabId);
}

export async function detach(tabId) {
  released.add(tabId);
  attached.delete(tabId);
  consoleBuf.delete(tabId);
  netLog.delete(tabId);
  forgetActivity(tabId);
  try {
    await chrome.debugger.detach({ tabId });
  } catch {
    // not attached
  }
}

/** Chrome detached us. `keepLogs` when the tab is still linked (another extension's frame pushed
 *  us out): the console and network record so far is what the agent came for, and the next
 *  action re-attaches and carries on adding to it. */
export function forget(tabId, { keepLogs = false } = {}) {
  attached.delete(tabId);
  forgetActivity(tabId);
  if (keepLogs) return;
  released.add(tabId);
  consoleBuf.delete(tabId);
  netLog.delete(tabId);
  consoleLast.delete(tabId);
  consoleFloor.delete(tabId);
}

function pushConsole(tabId, line, ts) {
  const buf = consoleBuf.get(tabId);
  if (!buf) return;
  if (ts <= (consoleFloor.get(tabId) ?? -Infinity)) return; // replayed on re-attach, or cleared
  if (ts > (consoleLast.get(tabId) ?? -Infinity)) consoleLast.set(tabId, ts);
  buf.push(line);
  if (buf.length > CONSOLE_KEEP) buf.splice(0, buf.length - CONSOLE_KEEP);
}

function remoteObjectText(o) {
  if (!o) return '';
  if ('value' in o) return typeof o.value === 'string' ? o.value : JSON.stringify(o.value);
  return o.description ?? o.unserializableValue ?? o.type;
}

/** "app.js:12:5" for the top frame of a stack, so an agent can go straight to the source. */
function where(stack, url, line, col) {
  const f = stack?.callFrames?.[0];
  const u = f?.url || url;
  if (!u) return undefined;
  const l = f ? f.lineNumber : line;
  const c = f ? f.columnNumber : col;
  return l == null ? u : `${u}:${l + 1}:${(c ?? 0) + 1}`;
}

function forgetActivity(tabId) {
  inflight.delete(tabId);
  lastActivity.delete(tabId);
  lastNav.delete(tabId);
}

/** Requests that can change what the page shows. Images, fonts, beacons and the like are left out:
 *  a page that lazy-loads images or pings analytics as it scrolls would otherwise never settle. */
const CONTENT_REQUESTS = new Set(['Document', 'XHR', 'Fetch', 'Script']);

function onActivity(tabId, method, p) {
  const live = inflight.get(tabId);
  if (!live) return;
  if (method === 'Network.requestWillBeSent') {
    if (!CONTENT_REQUESTS.has(p.type)) return;
    live.set(p.requestId, { at: Date.now() });
  } else if (method === 'Network.loadingFinished' || method === 'Network.loadingFailed') {
    if (!live.delete(p.requestId)) return;
  } else if (method === 'Page.frameNavigated') {
    if (p.frame?.parentId) return;
    lastNav.set(tabId, Date.now());
  } else return;
  lastActivity.set(tabId, Date.now());
}

function onNetwork(tabId, method, p) {
  const log = netLog.get(tabId);
  if (!log) return;
  if (method === 'Network.requestWillBeSent') {
    log.set(p.requestId, {
      id: p.requestId,
      method: p.request.method,
      url: p.request.url,
      type: p.type,
      started: p.wallTime ? new Date(p.wallTime * 1000).toISOString() : undefined,
      t0: p.timestamp,
    });
    if (log.size > NETWORK_KEEP) log.delete(log.keys().next().value);
    return;
  }
  const r = log.get(p.requestId);
  if (!r) return;
  if (method === 'Network.responseReceived') {
    r.status = p.response.status;
    r.statusText = p.response.statusText || undefined;
    r.mimeType = p.response.mimeType;
    r.fromCache = p.response.fromDiskCache || p.response.fromServiceWorker || undefined;
  } else if (method === 'Network.loadingFinished') {
    r.bytes = p.encodedDataLength;
    r.ms = Math.round((p.timestamp - r.t0) * 1000);
  } else if (method === 'Network.loadingFailed') {
    r.failed = p.canceled ? 'canceled' : p.blockedReason ? `blocked: ${p.blockedReason}` : p.errorText;
    r.ms = Math.round((p.timestamp - r.t0) * 1000);
  }
}

chrome.debugger.onEvent.addListener((source, method, params) => {
  const tabId = source.tabId;
  if (tabId == null) return;
  if (method === 'Page.fileChooserOpened') choosers.get(tabId)?.(params);
  if (method === 'Page.javascriptDialogOpening' && params.type === 'beforeunload') answerLeave(tabId);
  onActivity(tabId, method, params);
  if (method.startsWith('Network.')) {
    onNetwork(tabId, method, params);
  } else if (method === 'Runtime.consoleAPICalled') {
    const text = (params.args ?? []).map(remoteObjectText).join(' ');
    pushConsole(tabId, { level: params.type, text, source: where(params.stackTrace), at: new Date(params.timestamp).toISOString() }, params.timestamp);
  } else if (method === 'Runtime.exceptionThrown') {
    const d = params.exceptionDetails ?? {};
    const text = d.exception?.description ?? d.text ?? 'Uncaught exception';
    pushConsole(tabId, { level: 'exception', text, source: where(d.stackTrace, d.url, d.lineNumber, d.columnNumber), at: new Date(params.timestamp).toISOString() }, params.timestamp);
  } else if (method === 'Log.entryAdded') {
    // Browser-side messages: CSP violations, failed resource loads, deprecations.
    const e = params.entry;
    pushConsole(tabId, { level: e.level, text: e.text, source: e.url, origin: e.source, at: new Date(e.timestamp).toISOString() }, e.timestamp);
  }
});

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function tabInfo(tabId) {
  const t = await chrome.tabs.get(tabId);
  return { url: t.url ?? '', title: t.title ?? '' };
}

/** Wait for the tab to finish loading: it must be seen loading first, or stay complete a second. */
async function waitForLoad(tabId) {
  const start = Date.now();
  let sawLoading = false;
  while (Date.now() - start < LOAD_TIMEOUT_MS) {
    const t = await chrome.tabs.get(tabId);
    if (t.status === 'loading') sawLoading = true;
    else if (t.status === 'complete' && (sawLoading || Date.now() - start > 1000)) return true;
    await sleep(150);
  }
  return false;
}

/** No content request for this long after the last one ended, nothing loading: the page has settled. */
const QUIET_MS = 400;
/** A request open this long is a long poll or a stream, not the page still loading. */
const LONG_LIVED_MS = 4000;
/** How long past the action (a navigation's load included) settling may take. */
const SETTLE_MAX_MS = 5000;

/** Wait until the page has settled after an action begun at `since`, as Chrome reports it (the tab's
 *  load, and the requests in flight), for up to `max` ms after `from` (when the action itself
 *  returned). A page that keeps polling never settles; then it says so, and the agent looks for
 *  itself. */
async function settle(tabId, since, max, from = since) {
  for (;;) {
    const now = Date.now();
    const t = await chrome.tabs.get(tabId).catch(() => null);
    const busy = [...(inflight.get(tabId)?.values() ?? [])].filter((r) => now - r.at < LONG_LIVED_MS).length;
    const quietFor = now - Math.max(lastActivity.get(tabId) ?? 0, since);
    const navigated = (lastNav.get(tabId) ?? 0) >= since;
    if (!t || (t.status === 'complete' && busy === 0 && quietFor >= QUIET_MS)) {
      return { navigated, settled: true, waited_ms: now - since };
    }
    if (now - from >= max) {
      return {
        navigated,
        settled: false,
        waited_ms: now - since,
        note: t.status === 'loading'
          ? 'The page was still loading when maiTerm stopped waiting: take a snapshot, or browserWaitFor what you expect.'
          : "The page kept making requests and never went quiet (it may poll constantly), so maiTerm stopped waiting: take a snapshot, or browserWaitFor what you expect.",
      };
    }
    await sleep(50);
  }
}

// Under maiTerm's 30 s relay timeout, with room for a re-attach held up by another extension's frame.
const WAIT_MAX_S = 18;

/** In the page: resolve true once its text has (or, with gone, no longer has) `text`, watching DOM
 *  changes rather than polling; false after `ms`. Checks at most every 100 ms, since innerText
 *  lays the page out. */
const WAIT_FOR_TEXT = `function (text, gone, ms) {
  return new Promise((resolve) => {
    const ok = () => (document.body ? document.body.innerText : '').includes(text) !== gone;
    if (ok()) return resolve(true);
    let pending = false;
    const obs = new MutationObserver(() => {
      if (pending) return;
      pending = true;
      setTimeout(() => { pending = false; if (ok()) { done(); resolve(true); } }, 100);
    });
    const timer = setTimeout(() => { done(); resolve(ok()); }, ms);
    const done = () => { obs.disconnect(); clearTimeout(timer); };
    // Attributes too: text is often shown or hidden by a class or style change.
    obs.observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
  });
}`;

/** Wait for text to appear or go, or the URL to contain something, across navigations. */
async function waitFor(tabId, args) {
  const text = args.text != null && String(args.text) !== '' ? String(args.text) : null;
  const url = args.url != null && String(args.url) !== '' ? String(args.url) : null;
  if (text == null && url == null) throw new Error('Say what to wait for: text (with gone: true to wait for it to disappear), url, or both.');
  const gone = args.gone === true;
  const timeoutMs = Math.min(Math.max(Number(args.timeout ?? 10), 0.5), WAIT_MAX_S) * 1000;
  const start = Date.now();
  let kept = null;
  const patient = { seen: false };
  for (;;) {
    if (released.has(tabId)) {
      return { met: false, waited_ms: Date.now() - start, note: 'The tab was unlinked while waiting.' };
    }
    if (paused) throw pausedError();
    const info = await tabInfo(tabId);
    const urlOk = url == null || info.url.includes(url);
    let textOk = text == null;
    if (urlOk && text != null) {
      try {
        // Chrome may have cut maiTerm off meanwhile (a password manager's frame while the human
        // signs in, which is often what is being waited for): come back in once it lets us.
        await ensureAttached(tabId, { patient });
        kept = null;
        // Taken after the attach, which can itself take seconds, so the slice stays inside the timeout.
        const remaining = timeoutMs - (Date.now() - start);
        // Give the page a slice at a time: a navigation ends this context, and the next slice runs in the new page.
        const { result: doc } = await send(tabId, 'Runtime.evaluate', { expression: 'document' });
        const { result } = await send(tabId, 'Runtime.callFunctionOn', {
          objectId: doc.objectId,
          functionDeclaration: WAIT_FOR_TEXT,
          arguments: [{ value: text }, { value: gone }, { value: Math.max(0, Math.min(remaining, 2000)) }],
          awaitPromise: true,
          returnByValue: true,
        });
        textOk = result.value === true;
      } catch (e) {
        if (released.has(tabId) || paused) continue; // unlinked or paused meanwhile: the checks above answer
        // The page navigated mid-wait (look again in the new one), or Chrome detached maiTerm.
        if (/not attached|detached/i.test(String(e?.message ?? e))) attached.delete(tabId);
        kept = /^Could not attach/.test(e?.message) || e?.message === BLOCKED || e?.message === BLOCKED_IN_USE ? e.message : null;
        await sleep(kept ? 400 : 100);
      }
    }
    if (urlOk && textOk) return { met: true, waited_ms: Date.now() - start, ...(await tabInfo(tabId)) };
    if (Date.now() - start >= timeoutMs) {
      const what = [text != null ? `${gone ? 'no' : ''} "${text}" on the page`.trim() : null, url != null ? `a URL containing "${url}"` : null].filter(Boolean).join(' and ');
      return { met: false, waited_ms: Date.now() - start, note: `Gave up after ${Math.round(timeoutMs / 1000)} s waiting for ${what}.${kept ? ` The page couldn't be read: ${kept}` : ''}`, ...(await tabInfo(tabId)) };
    }
    if (!urlOk) await sleep(100);
  }
}

function refToNodeId(ref) {
  const m = /^e?(\d+)$/.exec(String(ref ?? '').trim());
  if (!m) throw new Error(`"${ref}" is not a ref from browserSnapshot (they look like e42).`);
  return Number(m[1]);
}

/** CDP's "no such node" errors, said in terms the agent can act on. */
function staleRef(e) {
  const msg = String(e?.message ?? e);
  if (/No node|Could not find node|does not belong|Node is detached/i.test(msg)) {
    return new Error('That element is no longer on the page: take a new browserSnapshot.');
  }
  return e instanceof Error ? e : new Error(msg);
}

async function objectIdFor(tabId, backendNodeId) {
  const { object } = await send(tabId, 'DOM.resolveNode', { backendNodeId });
  return object.objectId;
}

// ── snapshot ────────────────────────────────────────────────────────────────

/** Roles an agent acts on: these always get a ref. */
const INTERACTIVE = new Set([
  'button', 'link', 'textbox', 'searchbox', 'combobox', 'checkbox', 'radio', 'switch', 'slider',
  'spinbutton', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'option', 'tab', 'treeitem',
  'listbox', 'gridcell', 'columnheader', 'DisclosureTriangle',
]);
/** Wrappers that add nothing when unnamed: their children are lifted up a level. */
const TRANSPARENT = new Set(['none', 'generic', 'GenericContainer', 'InlineTextBox', 'LineBreak', 'Ignored', 'presentation']);
const STATE_PROPS = ['focused', 'checked', 'pressed', 'expanded', 'selected', 'disabled', 'required', 'readonly'];

function prop(node, name) {
  return node.properties?.find((p) => p.name === name)?.value?.value;
}

async function snapshot(tabId, args) {
  const max = Math.max(2000, Number(args.max_chars) || 40000);
  const { nodes } = await send(tabId, 'Accessibility.getFullAXTree');
  const byId = new Map(nodes.map((n) => [n.nodeId, n]));
  const root = nodes.find((n) => !n.parentId) ?? nodes[0];
  const lines = [];
  let size = 0;
  let truncated = false;

  const emit = (depth, text) => {
    if (truncated) return;
    const line = `${'  '.repeat(depth)}- ${text}`;
    size += line.length + 1;
    if (size > max) {
      truncated = true;
      return;
    }
    lines.push(line);
  };

  const walk = (node, depth, parentSaid) => {
    if (!node || truncated) return;
    const kids = () => (node.childIds ?? []).map((id) => byId.get(id));
    const role = node.role?.value ?? '';
    const name = (node.name?.value ?? '').replace(/\s+/g, ' ').trim();
    if (node.ignored || (TRANSPARENT.has(role) && !name)) {
      for (const k of kids()) walk(k, depth, parentSaid);
      return;
    }
    if (role === 'StaticText') {
      // Text its parent already said, as name or value ("link Sign in" → "Sign in"), is noise.
      if (name && !parentSaid.includes(name)) emit(depth, JSON.stringify(name));
      return;
    }
    let text = role === 'RootWebArea' ? 'document' : role;
    if (name) text += ` ${JSON.stringify(name.length > 200 ? name.slice(0, 200) + '…' : name)}`;
    const value = node.value?.value;
    if (value !== undefined && value !== '' && value !== name) text += ` value=${JSON.stringify(String(value).slice(0, 200))}`;
    const level = prop(node, 'level');
    if (level) text += ` level=${level}`;
    for (const p of STATE_PROPS) {
      const v = prop(node, p);
      if (v === true || v === 'true' || v === 'mixed') text += v === 'mixed' ? ` ${p}=mixed` : ` ${p}`;
    }
    const focusable = prop(node, 'focusable');
    if (node.backendDOMNodeId && (INTERACTIVE.has(role) || focusable)) text += ` [ref=e${node.backendDOMNodeId}]`;
    emit(depth, text);
    for (const k of kids()) walk(k, depth + 1, `${name}\n${value ?? ''}`);
  };

  walk(root, 0, '');
  const info = await tabInfo(tabId);
  let text = lines.join('\n');
  if (truncated) text += `\n… (cut at ${max} characters; pass a larger max_chars for more)`;
  return { ...info, text, truncated };
}

// ── input ───────────────────────────────────────────────────────────────────

async function click(tabId, args) {
  const backendNodeId = refToNodeId(args.ref);
  try {
    await send(tabId, 'DOM.scrollIntoViewIfNeeded', { backendNodeId }).catch(() => {});
    let quads = [];
    try {
      ({ quads } = await send(tabId, 'DOM.getContentQuads', { backendNodeId }));
    } catch {
      quads = [];
    }
    if (quads?.length) {
      const q = quads[0];
      const x = (q[0] + q[2] + q[4] + q[6]) / 4;
      const y = (q[1] + q[3] + q[5] + q[7]) / 4;
      await send(tabId, 'Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
      const clicks = args.double ? [1, 2] : [1];
      for (const clickCount of clicks) {
        await send(tabId, 'Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', clickCount });
        await send(tabId, 'Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', clickCount });
      }
    } else {
      // No box (zero-size, or off in a closed details): the DOM's own click.
      const objectId = await objectIdFor(tabId, backendNodeId);
      await send(tabId, 'Runtime.callFunctionOn', { objectId, functionDeclaration: 'function(){this.click()}' });
    }
  } catch (e) {
    throw staleRef(e);
  }
  return { clicked: true };
}

const KEYS = {
  Enter: { code: 'Enter', keyCode: 13, text: '\r' },
  Tab: { code: 'Tab', keyCode: 9 },
  Escape: { code: 'Escape', keyCode: 27 },
  Backspace: { code: 'Backspace', keyCode: 8 },
  Delete: { code: 'Delete', keyCode: 46 },
  ArrowLeft: { code: 'ArrowLeft', keyCode: 37 },
  ArrowUp: { code: 'ArrowUp', keyCode: 38 },
  ArrowRight: { code: 'ArrowRight', keyCode: 39 },
  ArrowDown: { code: 'ArrowDown', keyCode: 40 },
  Home: { code: 'Home', keyCode: 36 },
  End: { code: 'End', keyCode: 35 },
  PageUp: { code: 'PageUp', keyCode: 33 },
  PageDown: { code: 'PageDown', keyCode: 34 },
  Space: { code: 'Space', keyCode: 32, text: ' ', key: ' ' },
};

// CDP modifier bits. "Mod" is Cmd on a Mac and Ctrl elsewhere, so an agent needn't know which.
const MODIFIERS = { Alt: 1, Ctrl: 2, Control: 2, Meta: 4, Cmd: 4, Shift: 8 };
const IS_MAC = /Mac/i.test(navigator.userAgentData?.platform ?? navigator.platform ?? '');
// A synthetic Cmd/Ctrl+letter is only a key event: the browser's editing command behind it (select
// all, undo…) never runs unless it is named.
const EDIT_COMMANDS = { a: 'selectAll', z: 'undo', x: 'cut', c: 'copy', v: 'paste' };

// The US-layout key behind each punctuation character, unshifted then shifted, with its Windows key
// code: a page that splits on a comma or a semicolon looks for key code 188 or 186.
const PUNCT = [
  ['Comma', 188, ',', '<'], ['Period', 190, '.', '>'], ['Slash', 191, '/', '?'], ['Semicolon', 186, ';', ':'],
  ['Quote', 222, "'", '"'], ['BracketLeft', 219, '[', '{'], ['BracketRight', 221, ']', '}'],
  ['Backslash', 220, '\\', '|'], ['Minus', 189, '-', '_'], ['Equal', 187, '=', '+'], ['Backquote', 192, '`', '~'],
];
const PUNCT_KEYS = new Map();
for (const [code, keyCode, plain, shifted] of PUNCT) {
  PUNCT_KEYS.set(plain, { code, keyCode, text: plain });
  PUNCT_KEYS.set(shifted, { code, keyCode, text: shifted, shift: true });
}
for (const [i, ch] of [...')!@#$%^&*('].entries()) PUNCT_KEYS.set(ch, { code: `Digit${i}`, keyCode: 48 + i, text: ch, shift: true });

/** The key that types one character. A letter or digit has its own key code, punctuation the US
 *  key it sits on. Never its character code: that is ANOTHER key's code ("." is 46, Delete; "(" is
 *  40, ArrowDown), which Chrome runs instead of typing it. Anything else (an accented letter, an
 *  emoji) is sent as key code 0 and only its text is typed. */
function singleChar(ch) {
  if (/^[a-z]$/i.test(ch)) return { code: `Key${ch.toUpperCase()}`, keyCode: ch.toUpperCase().charCodeAt(0), text: ch, shift: ch !== ch.toLowerCase() };
  if (/^[0-9]$/.test(ch)) return { code: `Digit${ch}`, keyCode: ch.charCodeAt(0), text: ch };
  if (ch === ' ') return KEYS.Space;
  return PUNCT_KEYS.get(ch) ?? { code: '', keyCode: 0, text: ch };
}

/** Text no longer than this, on one line, is typed key by key (`type`): each key is two round
 *  trips, and the whole command has maiTerm's 30 s to answer. */
const KEYSTROKE_LIMIT = 200;

/** Type text one key at a time, as a person does: a keydown, keypress and keyup per character.
 *  Some fields keep their own copy of the text from those keys and ignore what arrives without
 *  them, so a chip field (an address that becomes a row on Enter) stayed empty under insertText. */
async function typeKeys(tabId, text) {
  for (const ch of text) {
    const k = singleChar(ch);
    const base = { key: k.key ?? ch, code: k.code, windowsVirtualKeyCode: k.keyCode, nativeVirtualKeyCode: k.keyCode, modifiers: k.shift ? 8 : 0 };
    await send(tabId, 'Input.dispatchKeyEvent', { type: 'keyDown', ...base, text: k.text, unmodifiedText: k.text });
    await send(tabId, 'Input.dispatchKeyEvent', { type: 'keyUp', ...base });
  }
}

/** One key, or a combination like Shift+Tab or Mod+A. Goes to whatever has focus, in any frame. */
async function press(tabId, combo) {
  const parts = String(combo).split('+');
  const key = parts.length > 1 && parts.at(-1) === '' ? '+' : parts.pop(); // "Mod++" is Mod and "+"
  let modifiers = 0;
  for (const m of parts.filter(Boolean)) {
    const bit = m === 'Mod' ? (IS_MAC ? 4 : 2) : MODIFIERS[m];
    if (!bit) throw new Error(`Unknown modifier "${m}" in "${combo}". Use Shift, Alt, Ctrl, Meta (Cmd) or Mod (Cmd on a Mac, Ctrl elsewhere).`);
    modifiers |= bit;
  }
  const k = KEYS[key] ?? (key?.length === 1 ? singleChar(key) : null);
  if (!k) throw new Error(`Unknown key "${key}". Use Enter, Tab, Escape, Backspace, Delete, an arrow key, Home, End, PageUp, PageDown, Space or one character, optionally after modifiers (Shift+Tab, Mod+A).`);
  // Mod alone runs the editing command; Mod+Shift+Z is redo, and any other Shift or Alt combination
  // is left to the page (Mod+Shift+V is not a plain paste).
  const mod = IS_MAC ? 4 : 2;
  const lower = key.toLowerCase();
  const command =
    modifiers === mod ? EDIT_COMMANDS[lower] : modifiers === (mod | 8) && lower === 'z' ? 'redo' : undefined;
  // With Ctrl, Alt or Cmd held a key types nothing.
  const text = modifiers & 7 ? undefined : k.text;
  const base = { key: k.key ?? key, code: k.code, windowsVirtualKeyCode: k.keyCode, nativeVirtualKeyCode: k.keyCode, modifiers };
  await send(tabId, 'Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', ...base, ...(text ? { text } : {}), ...(command ? { commands: [command] } : {}) });
  await send(tabId, 'Input.dispatchKeyEvent', { type: 'keyUp', ...base });
}

/** The element that really has focus: through open shadow roots and same-origin frames (into an
 *  editable body too: a rich-text editor's frame keeps focus on its body). Stops at a cross-origin
 *  frame or a closed shadow root, which the page can't see into. */
const DEEPEST_FOCUS = `function () {
  let el = this;
  for (;;) {
    const inner = el.shadowRoot ? el.shadowRoot.activeElement
      : (el.tagName === 'IFRAME' || el.tagName === 'FRAME') ? (() => { try { const d = el.contentDocument; return d && (d.activeElement !== d.body || d.body?.isContentEditable) ? d.activeElement : null; } catch { return null; } })()
      : null;
    if (!inner) return el;
    el = inner;
  }
}`;

/** The focused element takes typed text: a text-like input, a textarea, or rich-text editing. Not a
 *  button, checkbox, row or the page body, where a key press does something else. */
const IS_TEXT_FIELD = `function () {
  if (this.isContentEditable) return true;
  if (this.tagName === 'TEXTAREA') return !this.disabled && !this.readOnly;
  if (this.tagName !== 'INPUT') return false;
  const t = (this.type || 'text').toLowerCase();
  return ['text', 'search', 'email', 'url', 'tel', 'password', 'number'].includes(t) && !this.disabled && !this.readOnly;
}`;

/** What has focus in this element's own document or shadow tree: the element itself when it has
 *  it, else whatever it handed focus to. */
const FOCUS_NOW = `function () {
  const root = this.getRootNode();
  return (root && root.activeElement) || this.ownerDocument.activeElement;
}`;

/** Select an editable's whole contents, so typing replaces them (works with React-style inputs). */
const SELECT_ALL = `function () {
  if (typeof this.select === 'function' && ('value' in this)) { this.select(); return true; }
  if (this.isContentEditable) { const r = this.ownerDocument.createRange(); r.selectNodeContents(this);
    const s = this.ownerDocument.getSelection(); s.removeAllRanges(); s.addRange(r); return true; }
  return false;
}`;

/** Focus is past what the page can reach: a cross-origin frame, or a closed shadow root (which only
 *  the debugger can see). Only there is select-all-by-keyboard the way to clear the field. */
async function focusIsOutOfReach(tabId, objectId) {
  const { node } = await send(tabId, 'DOM.describeNode', { objectId, depth: 1, pierce: true });
  if (node.nodeName === 'IFRAME' || node.nodeName === 'FRAME') {
    // A frame the walk could read but stopped at has nothing focused inside: typing goes nowhere.
    const { result } = await send(tabId, 'Runtime.callFunctionOn', {
      objectId,
      functionDeclaration: 'function () { try { return !this.contentDocument; } catch { return true; } }',
      returnByValue: true,
    });
    return result.value === true;
  }
  return (node.shadowRoots ?? []).some((r) => r.shadowRootType === 'closed');
}

async function type(tabId, args) {
  const text = String(args.text ?? '');
  let objectId;
  try {
    if (args.ref) {
      const backendNodeId = refToNodeId(args.ref);
      await send(tabId, 'DOM.scrollIntoViewIfNeeded', { backendNodeId }).catch(() => {});
      await send(tabId, 'DOM.focus', { backendNodeId });
      objectId = await objectIdFor(tabId, backendNodeId);
    } else {
      const { result } = await send(tabId, 'Runtime.evaluate', { expression: 'document.activeElement' });
      objectId = result.objectId;
    }
  } catch (e) {
    throw staleRef(e);
  }
  let notCleared = false;
  // Only keys sent to a text field the page can see are safe: on a button Space clicks it, and on a
  // page with single-key shortcuts each character would run one. Anywhere else the text is inserted
  // whole, which does nothing outside an editable.
  let textField = false;
  const deepest = objectId
    ? (await send(tabId, 'Runtime.callFunctionOn', { objectId, functionDeclaration: DEEPEST_FOCUS })).result.objectId ?? objectId
    : undefined;
  if (deepest) {
    // Asked of where focus really is, which a ref'd wrapper may have handed on to an input inside
    // it (or which may have stayed on the body): the keys go there, not to the ref.
    const focused = (await send(tabId, 'Runtime.callFunctionOn', { objectId: deepest, functionDeclaration: FOCUS_NOW })).result.objectId;
    const at = focused ? (await send(tabId, 'Runtime.callFunctionOn', { objectId: focused, functionDeclaration: DEEPEST_FOCUS })).result.objectId ?? focused : undefined;
    if (at) textField = (await send(tabId, 'Runtime.callFunctionOn', { objectId: at, functionDeclaration: IS_TEXT_FIELD, returnByValue: true })).result.value === true;
  }
  if (args.clear !== false && deepest) {
    const { result } = await send(tabId, 'Runtime.callFunctionOn', { objectId: deepest, functionDeclaration: SELECT_ALL, returnByValue: true });
    let selected = result.value === true;
    // Out of the page's reach: select all with the keyboard, which goes to whatever has focus.
    // Only then: on a list row or a button, Mod+A could select every item and Delete remove them.
    if (!selected && (await focusIsOutOfReach(tabId, deepest).catch(() => false))) {
      await press(tabId, 'Mod+A');
      selected = true;
    }
    if (!selected) notCleared = true;
    else if (!text) await press(tabId, 'Delete');
  }
  // Short, one-line text goes into a text field key by key. A line break or tab would be Enter or
  // Tab (a submit, a focus move), and a long text would take a round trip per character: those
  // are inserted whole.
  if (text && textField && [...text].length <= KEYSTROKE_LIMIT && !/[\u0000-\u001f\u007f]/.test(text)) await typeKeys(tabId, text);
  else if (text) await send(tabId, 'Input.insertText', { text });
  if (args.submit) await press(tabId, 'Enter');
  return {
    typed: true,
    ...(notCleared ? { note: "What has focus isn't a text field, so nothing was cleared, and the text may have gone nowhere: take a snapshot to check." } : {}),
    ...(await tabInfo(tabId)),
  };
}

// ── the rest ────────────────────────────────────────────────────────────────

/** Does loading `target` only move within the page at `from`? */
function onlyFragment(from, target) {
  return target.includes('#') && target.split('#')[0] === String(from ?? '').split('#')[0];
}

const UNSAVED =
  'The page has unsaved changes, so it was not left and nothing was loaded. Save them in the page first. ' +
  'In a tab you opened yourself (opened_by_you in browserStatus), if they are only what you typed and no longer needed, call this again with discard_changes: true. ' +
  'In any other tab, ask your human: the changes may be theirs.';

async function navigate(tabId, args) {
  const target = String(args.url ?? '').trim();
  if (!target) throw new Error('url is required');
  const go = async () => {
    if (target === 'back') return chrome.tabs.goBack(tabId);
    if (target === 'forward') return chrome.tabs.goForward(tabId);
    if (target === 'reload') return chrome.tabs.reload(tabId);
    // A scheme, but not a port: `localhost:3000/x` is a host (tools.rs `has_scheme` agrees). With
    // none, https, except a local dev server, which is http as in Chrome's address bar.
    const local = /^(localhost|127(\.\d+){3}|\[::1\])([:/?#]|$)/i.test(target);
    const url = /^[a-z][a-z0-9+.-]*:(?!\d)/i.test(target) ? target : `${local ? 'http' : 'https'}://${target}`;
    return chrome.tabs.update(tabId, { url });
  };
  const discard = args.discard_changes === true;
  // Asked first, so the dialog doesn't even flash; `answering` is for what the page doesn't say. A
  // page that can't be asked is still navigated: a reload is how a stuck one is got going again.
  // Not for a move that may stay in the page, where Chrome doesn't ask: a new #fragment, or back and
  // forward in a one-page app (when those do leave, `answering` has the dialog).
  const inPage = target === 'back' || target === 'forward' || onlyFragment((await chrome.tabs.get(tabId)).url, target);
  if (!discard && !inPage && (await hasUnsaved(tabId).catch(() => false))) throw new Error(UNSAVED);
  const { result } = await answering(tabId, (asked) => {
    const loaded = go().then(() => waitForLoad(tabId));
    loaded.catch(() => {}); // reported below, unless the page stayed first
    return Promise.race([loaded.then((l) => ({ loaded: l })), asked.then(() => null)]);
  }, { discard });
  if (!result) throw new Error(UNSAVED);
  return result;
}

async function screenshot(tabId, args) {
  const params = { format: 'png', fromSurface: true };
  if (args.full_page) {
    const m = await send(tabId, 'Page.getLayoutMetrics');
    const size = m.cssContentSize ?? m.contentSize;
    params.captureBeyondViewport = true;
    params.format = 'jpeg';
    params.quality = 80;
    params.clip = { x: 0, y: 0, width: Math.ceil(size.width), height: Math.min(Math.ceil(size.height), 10000), scale: 1 };
  }
  const { data } = await send(tabId, 'Page.captureScreenshot', params);
  return { data, mimeType: params.format === 'png' ? 'image/png' : 'image/jpeg' };
}

async function evaluate(tabId, args) {
  const r = await send(tabId, 'Runtime.evaluate', {
    expression: String(args.expression ?? ''),
    returnByValue: true,
    awaitPromise: true,
    userGesture: true,
  });
  if (r.exceptionDetails) {
    const err = new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text ?? 'The expression threw');
    err.isPageException = true;
    throw err;
  }
  return { type: r.result.type, value: r.result.value ?? r.result.description ?? null };
}

const ERROR_LEVELS = new Set(['error', 'exception', 'assert']);

function consoleRead(tabId, args) {
  const buf = consoleBuf.get(tabId) ?? [];
  let messages = buf.slice();
  if (args.errors_only) messages = messages.filter((m) => ERROR_LEVELS.has(m.level));
  if (args.clear) {
    buf.length = 0;
    // A later re-attach replays the page's messages; the cleared ones must stay cleared.
    consoleLast.set(tabId, Date.now());
  }
  return { messages, note: messages.length ? undefined : 'Nothing logged since maiTerm attached. Reload the page (browserNavigate "reload") to capture what it logs while loading.' };
}

async function network(tabId, args) {
  const log = netLog.get(tabId) ?? new Map();
  if (args.request_id) {
    const r = log.get(String(args.request_id));
    if (!r) throw new Error('No such request in the log: list them with browserNetwork first.');
    const { body, base64Encoded } = await send(tabId, 'Network.getResponseBody', { requestId: r.id }).catch((e) => {
      throw new Error(`The browser no longer holds that response body (${e?.message ?? e}).`);
    });
    const text = base64Encoded ? `(binary, ${body.length} base64 characters)` : body;
    return { ...strip(r), body: text.length > BODY_MAX ? `${text.slice(0, BODY_MAX)}… (${text.length} characters)` : text };
  }
  const q = String(args.filter ?? '').toLowerCase();
  let rows = [...log.values()];
  if (args.failed_only) rows = rows.filter((r) => r.failed || r.status >= 400);
  if (q) rows = rows.filter((r) => r.url.toLowerCase().includes(q));
  if (!args.include_static) rows = rows.filter((r) => r.failed || r.status >= 400 || !['Image', 'Font', 'Stylesheet', 'Media'].includes(r.type));
  if (args.clear) log.clear();
  return {
    requests: rows.slice(-100).map(strip),
    note: rows.length > 100 ? `${rows.length - 100} older requests not shown` : rows.length ? undefined : 'No requests since maiTerm attached. Reload the page (browserNavigate "reload") to capture its loading requests.',
  };
}

function strip(r) {
  const { t0, ...rest } = r;
  return rest;
}

// ── upload ──────────────────────────────────────────────────────────────────
// docs/browser-link.md §4.1. maiTerm read the files and decided they may go (or the human approved
// them); here they become real File objects in the page. Chrome's own set-files-by-path
// (DOM.setFileInputFiles) answers "Not allowed" to an extension without "Allow access to file
// URLs", which a store install doesn't have (verified), and it would read the disk at upload time
// rather than the copy that was approved.

/** tabId → called with the file picker maiTerm is waiting for (Page.fileChooserOpened). */
const choosers = new Map();
/** A page may open a file picker only while the click's user activation lasts, which Chrome
 *  ends 5 s after it. Interception stays on for that long, so a page that opens its picker late
 *  (after a lazy import or a request) is still caught, and once it is off no page can open one
 *  from that click on the human's screen. */
const CHOOSER_WAIT_MS = 5500;
/** tabId → the upload running on it. Uploads on one tab run one after another: two at once would
 *  share the one chooser waiter and the interception switch, so one's cleanup could let the
 *  other's picker through to the human's screen. */
const uploading = new Map();
/** The bytes and the File objects are made in a world of our own, where the page's scripts can't
 *  see the bytes on their way in or replace DataTransfer and File; the DOM and its events are shared. */
const UPLOAD_WORLD = 'maiterm-upload';

/** Run `act` with the page's file picker intercepted: the picker it opens is reported, never
 *  shown. Off again straight after, so the human's own upload button opens their picker. */
async function catchChooser(tabId, act) {
  let found;
  const opened = new Promise((r) => (found = r));
  choosers.set(tabId, found);
  await send(tabId, 'Page.setInterceptFileChooserDialog', { enabled: true });
  try {
    await act();
    return await Promise.race([opened, sleep(CHOOSER_WAIT_MS).then(() => null)]);
  } finally {
    choosers.delete(tabId);
    await send(tabId, 'Page.setInterceptFileChooserDialog', { enabled: false }).catch(() => {});
  }
}

function attr(node, name) {
  const a = node.attributes ?? [];
  for (let i = 0; i + 1 < a.length; i += 2) if (a[i].toLowerCase() === name) return a[i + 1];
  return null;
}

const isFileInput = (node) => node.nodeName === 'INPUT' && String(attr(node, 'type') ?? '').toLowerCase() === 'file';

/** How a file field reads in a list the agent picks from. */
function fieldLabel(node) {
  const bits = ['id', 'name', 'aria-label', 'accept'].map((k) => (attr(node, k) ? `${k}=${attr(node, k)}` : null)).filter(Boolean);
  if (attr(node, 'multiple') != null) bits.push('multiple');
  return `e${node.backendNodeId}${bits.length ? ` (${bits.join(', ')})` : ''}`;
}

/** The page's file fields, hidden ones included (most are). Not inside iframes or shadow roots. */
async function fileInputs(tabId) {
  const { root } = await send(tabId, 'DOM.getDocument', { depth: 0 });
  const { nodeIds } = await send(tabId, 'DOM.querySelectorAll', { nodeId: root.nodeId, selector: 'input[type=file]' });
  return Promise.all(nodeIds.map(async (nodeId) => (await send(tabId, 'DOM.describeNode', { nodeId })).node));
}

/** The element as an object in our own world, in the frame it belongs to when that is known. */
async function uploadObject(tabId, backendNodeId, frameId) {
  try {
    const fid = frameId ?? (await send(tabId, 'Page.getFrameTree')).frameTree.frame.id;
    const { executionContextId } = await send(tabId, 'Page.createIsolatedWorld', { frameId: fid, worldName: UPLOAD_WORLD });
    const { object } = await send(tabId, 'DOM.resolveNode', { backendNodeId, executionContextId });
    return object.objectId;
  } catch {
    // An element in a child frame, resolved against the top frame's world: its own frame's.
    return objectIdFor(tabId, backendNodeId);
  }
}

/** One piece of a file, kept on the element in our world until the files are made. */
const PUT_PART = `function (i, b64) {
  const s = atob(b64);
  const u = new Uint8Array(s.length);
  for (let k = 0; k < s.length; k++) u[k] = s.charCodeAt(k);
  ((this.__maitermUpload ??= [])[i] ??= []).push(u);
}`;
const MAKE_FILES = `const parts = this.__maitermUpload ?? [];
  delete this.__maitermUpload;
  const dt = new DataTransfer();
  files.forEach((f, i) => dt.items.add(new File(parts[i] ?? [], f.name, { type: f.type || 'application/octet-stream', lastModified: Date.now() })));`;
/** Into a file field, as the picker would: its files set, then input and change. */
const FILL = `function (files) {
  ${MAKE_FILES}
  if (dt.files.length > 1 && !this.multiple) return { error: 'That file field takes one file; ' + dt.files.length + ' were sent.' };
  this.files = dt.files;
  this.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
  this.dispatchEvent(new Event('change', { bubbles: true, composed: true }));
  return { count: this.files.length };
}`;
/** Onto a drop zone, as a drag from the desktop would: dragenter, dragover, drop at its centre. */
const DROP = `function (files) {
  ${MAKE_FILES}
  const r = this.getBoundingClientRect();
  const at = { clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 };
  const ev = (type) => new DragEvent(type, { bubbles: true, cancelable: true, composed: true, dataTransfer: dt, ...at });
  this.dispatchEvent(ev('dragenter'));
  const over = ev('dragover');
  this.dispatchEvent(over);
  const drop = ev('drop');
  this.dispatchEvent(drop);
  return { count: dt.files.length, accepted: drop.defaultPrevented || over.defaultPrevented };
}`;

function upload(tabId, args) {
  const prev = uploading.get(tabId) ?? Promise.resolve();
  const mine = prev.catch(() => {}).then(() => uploadNow(tabId, args));
  const tail = mine.catch(() => {});
  uploading.set(tabId, tail);
  tail.then(() => {
    if (uploading.get(tabId) === tail) uploading.delete(tabId);
  });
  return mine;
}

/** The files may go only to the site the agent (or the human's approval) meant: a navigation can
 *  land while they are on their way from maiTerm, or the click that opens the picker can move the
 *  page. `site` is the page's host[:port] as maiTerm read it ("" for none); an older maiTerm sends none. */
async function onSite(tabId, site) {
  if (site == null) return;
  // A page with no host (a local file, data:, blob:) names no site, and any two of them would
  // compare equal: files go only to a page on a site.
  if (site === '') throw new Error('Files are uploaded only to a page on a website, not a local file, data: or blob: page. Nothing was uploaded.');
  const { url } = await tabInfo(tabId);
  let host = '';
  try {
    host = new URL(url).host;
  } catch {}
  if (host !== site) throw new Error(`The tab is on ${host || url} now, not ${site}, so nothing was uploaded.`);
}

/** What the files would go into, found without clicking anything: a drop zone, a file field (the
 *  agent's ref, or the page's only one), or a button whose picker is known only once it is clicked. */
async function uploadTarget(tabId, args) {
  if (args.ref != null && String(args.ref) !== '') {
    const target = refToNodeId(args.ref);
    const { node } = await send(tabId, 'DOM.describeNode', { backendNodeId: target }).catch((e) => {
      throw staleRef(e);
    });
    if (args.drop) return { how: 'drop', target };
    if (isFileInput(node)) return { how: 'field', target, multiple: attr(node, 'multiple') != null };
    return { how: 'picker', target };
  }
  const inputs = await fileInputs(tabId);
  if (!inputs.length) {
    throw new Error(
      'This page has no file field outside iframes and shadow roots. Pass ref: the upload button or link (it is clicked, and the ' +
        'file picker it opens is filled), or a drop zone with drop: true.',
    );
  }
  if (inputs.length > 1) {
    throw new Error(`This page has ${inputs.length} file fields: pass ref to say which. ${inputs.map(fieldLabel).join('; ')}.`);
  }
  return { how: 'field', target: inputs[0].backendNodeId, multiple: attr(inputs[0], 'multiple') != null };
}

/** A bare one-file field is not clicked, so files can't go in one after another: setting it again
 *  replaces the last, and a page that reads it only on submit would silently get one. */
const oneFileField = (n) =>
  new Error(
    `That file field takes one file; ${n} were sent. Pass the page's upload button or link as ref instead (its picker is then ` +
      'opened once for each file, as a person would), or upload the files in separate calls.',
  );

/** maiTerm asks this before it shows the human a card, so an upload that is going to fail is
 *  refused before anyone approves it. Nothing is clicked: a button's picker is checked when used. */
async function uploadCheck(tabId, args) {
  await onSite(tabId, args.site);
  const t = await uploadTarget(tabId, args);
  if (t.how === 'field' && Number(args.count) > 1 && !t.multiple) throw oneFileField(Number(args.count));
  return { ok: true, how: t.how };
}

/** Make the files in the page and hand them to the element: FILL for a field, DROP for a drop zone. */
/** `progress.filling` is set once the call that hands the files over is sent, and `progress.answered`
 *  once the page answers it: sent but unanswered (a detach, a timeout) means the page may have them. */
async function putFiles(tabId, target, frameId, fn, parts, meta, progress = {}) {
  const objectId = await uploadObject(tabId, target, frameId).catch((e) => {
    throw staleRef(e);
  });
  for (let i = 0; i < parts.length; i++) {
    for (const b64 of parts[i]) {
      await send(tabId, 'Runtime.callFunctionOn', { objectId, functionDeclaration: PUT_PART, arguments: [{ value: i }, { value: b64 }] });
    }
  }
  progress.filling = true;
  const r = await send(tabId, 'Runtime.callFunctionOn', { objectId, functionDeclaration: fn, arguments: [{ value: meta }], returnByValue: true });
  progress.answered = true;
  if (r.exceptionDetails) throw new Error(`The page refused the files: ${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
  const v = r.result?.value ?? {};
  if (v.error) throw new Error(v.error);
  return v;
}

/** Click the agent's button and catch the picker it opens. */
async function openPicker(tabId, ref) {
  const chooser = await catchChooser(tabId, () => click(tabId, { ref }));
  if (!chooser) {
    throw new Error(
      'Clicking that opened no file picker. If it is a drop zone, call browserUpload again with drop: true; ' +
        'if the page has a file field, pass its ref, or no ref when it has only one.',
    );
  }
  if (chooser.backendNodeId == null) {
    throw new Error("That opened a file picker that isn't a file field (the page's own file-system picker), which maiTerm can't fill. Look for a file field or a drop zone instead.");
  }
  return chooser;
}

async function uploadNow(tabId, args) {
  await onSite(tabId, args.site);
  const files = Array.isArray(args.files) ? args.files : [];
  const parts = Array.isArray(args.parts) ? args.parts : [];
  if (!files.length || parts.length !== files.length) throw new Error('maiTerm sent no file to upload: ask again.');
  const meta = files.map((f) => ({ name: String(f.name ?? 'file'), type: String(f.type ?? '') }));
  const t = await uploadTarget(tabId, args);
  if (t.how === 'field' && files.length > 1 && !t.multiple) throw oneFileField(files.length);
  if (t.how !== 'picker') {
    await onSite(tabId, args.site);
    const v = await putFiles(tabId, t.target, undefined, t.how === 'drop' ? DROP : FILL, parts, meta);
    const out = { uploaded: meta.map((f) => f.name), how: t.how };
    if (t.how === 'drop' && !v.accepted) {
      out.note = "The page didn't take the drop (nothing on it handled the files): check the page. Its upload button or file field may work instead.";
    }
    return out;
  }
  // A button: its picker is opened, filled, and opened again for the rest when it takes one file
  // at a time, as a person would pick them (Meta's Attach adds each to the files it lists).
  // Each file is in one of three states, and the agent is told which: in the page (the fill was
  // answered), unknown (the fill was sent and never answered: the page may have it), or not sent.
  const done = [];
  let rounds = 0;
  while (done.length < files.length) {
    const from = done.length;
    let take = 1;
    const progress = {};
    try {
      const chooser = await openPicker(tabId, args.ref);
      take = chooser.mode === 'selectMultiple' ? files.length - from : 1;
      await onSite(tabId, args.site);
      await putFiles(tabId, chooser.backendNodeId, chooser.frameId, FILL, parts.slice(from, from + take), meta.slice(from, from + take), progress);
      done.push(...meta.slice(from, from + take).map((f) => f.name));
      rounds++;
    } catch (e) {
      const unknown = progress.filling && !progress.answered ? meta.slice(from, from + take).map((f) => f.name) : [];
      const left = meta.slice(from + unknown.length).map((f) => f.name);
      const list = (names) => names.join(', ');
      const be = (names) => (names.length === 1 ? 'was' : 'were');
      // Some messages already end "so nothing was uploaded" (onSite): said once, and only when true.
      let msg = String(e?.message ?? e).replace(/,?\s*so nothing was uploaded\.?\s*$/i, '.').replace(/\s*Nothing was uploaded\.?\s*$/, '');
      if (CUT_OFF.test(msg)) {
        msg = "Chrome detached maiTerm from the tab (another extension's frame, usually a password manager's popup, appeared).";
      }
      if (!done.length && !unknown.length) throw new Error(`${msg} Nothing was uploaded.`);
      const said = [done.length ? `${list(done)} went into the page's file picker, then: ${msg}` : msg];
      if (unknown.length) said.push(`${list(unknown)} ${be(unknown)} being put in when that happened, so the page may have ${unknown.length === 1 ? 'it' : 'them'}: check the page before sending ${unknown.length === 1 ? 'it' : 'them'} again.`);
      if (left.length) said.push(`${list(left)} ${be(left)} not uploaded: send only ${left.length === 1 ? 'that one' : 'those'} again.`);
      const err = new Error(said.join(' '));
      // Each file's state is known or named as unknown, so runAction's blanket "it may or may not
      // have happened" must not replace this.
      err.partial = true;
      throw err;
    }
  }
  const out = { uploaded: done, how: 'picker' };
  if (rounds > 1) {
    out.note = `That file picker takes one file at a time, so it was opened ${rounds} times, once for each file. Check the page lists all ${done.length}: a page that keeps only the last file picked shows one.`;
  }
  return out;
}

/** Run one action on a linked tab. Pages Chrome won't let an extension debug fail clearly. */
/** `onStart`: called once the debugger is attached, just before the action itself, which is when
 *  Chrome's 5 s window for a page to open a tab begins (background.js counts joins from it). */
export async function runAction(tabId, action, args = {}, onStart = () => {}) {
  // maiTerm sent a command for it, so it is linked (again).
  released.delete(tabId);
  const { url } = await tabInfo(tabId);
  if (!DEBUGGABLE(url)) {
    if (action !== 'navigate') {
      throw new Error(`The browser doesn't let extensions work on ${url.split('/').slice(0, 3).join('/')} pages. Navigate somewhere else first.`);
    }
    // Navigating away is done through chrome.tabs, which needs no debugger.
    return { ...(await navigate(tabId, args)), ...(await tabInfo(tabId)) };
  }
  // Before attaching too: focus emulation makes the page's focused field open the popup.
  // A read leaves the password manager to a human who is there, and a wait always does.
  const quiet = !READS.has(action) || (action !== 'wait' && !attached.has(tabId) && !(await humanOn(tabId)));
  const unhush = quiet ? await hush(tabId) : null;
  try {
    if (READS.has(action)) return await perform(tabId, action, args, onStart);
    const { result, kept } = await answering(tabId, () => perform(tabId, action, args, onStart), { discard: action === 'navigate' && args.discard_changes === true });
    return kept ? { ...result, note: [result?.note, STAYED].filter(Boolean).join(' ') } : result;
  } catch (e) {
    // Mid-command ("Detached while handling command") or between two commands ("Debugger is not
    // attached to the tab"): the same thing to the agent.
    if (e?.isPageException || e?.partial || !CUT_OFF.test(String(e?.message ?? e))) throw e;
    // Pushed out mid-command (another extension's frame appeared). A read is safe to repeat; an
    // action may or may not have happened, so the agent is told to look before repeating it.
    attached.delete(tabId);
    // The human closed the bar mid-command. Chrome sends the detach event before failing the
    // commands it cut off, so `paused` is already set here.
    if (paused) {
      if (READS.has(action)) throw pausedError();
      throw pausedError(`${PAUSED} Their pause came during that ${action}: it may or may not have happened, so take a snapshot once they resume, before repeating it.`);
    }
    if (READS.has(action)) return perform(tabId, action, args, onStart);
    throw new Error(
      `Chrome detached maiTerm from the tab during that ${action} (another extension's frame, usually a password manager's popup, appeared). ` +
        'It may or may not have happened: take a snapshot before repeating it.',
    );
  } finally {
    unhush?.();
  }
}

const STAYED = 'The page has unsaved changes and asked before leaving, so it was kept where it is: nothing was closed or loaded.';

/** Pages Chrome lets an extension debug: not its own, nor the web store. */
const DEBUGGABLE = (url) => !/^(chrome|edge|brave|about|devtools|chrome-extension):/i.test(url ?? '') && !/chromewebstore\.google\.com|chrome\.google\.com\/webstore/.test(url ?? '');

/** Actions that change nothing, so repeating one after a detach is harmless. */
const READS = new Set(['snapshot', 'screenshot', 'console', 'network', 'wait', 'uploadCheck']);

/** An action that can change the page, then the wait for it to settle (navigated, settled,
 *  waited_ms), then where the tab is now. This is what spares the agent sleeping between steps. */
async function settled(tabId, act) {
  const since = Date.now();
  const r = await act();
  const s = await settle(tabId, since, SETTLE_MAX_MS, Date.now());
  // Both may have something to say (type: nothing was cleared; settle: the page never went quiet).
  const note = [r.note, s.note].filter(Boolean).join(' ') || undefined;
  return { ...r, ...s, ...(note ? { note } : {}), ...(await tabInfo(tabId)) };
}

async function perform(tabId, action, args, onStart = () => {}) {
  // It attaches itself, and goes on waiting while it can't.
  if (action === 'wait') return waitFor(tabId, args);
  try {
    await ensureAttached(tabId);
  } catch (e) {
    // Pushed out while still attaching: nothing has been done yet, so once more is safe.
    if (paused || !CUT_OFF.test(String(e?.message ?? e))) throw e;
    attached.delete(tabId);
    await ensureAttached(tabId);
  }
  onStart();
  switch (action) {
    case 'navigate':
      return settled(tabId, () => navigate(tabId, args));
    case 'snapshot':
      return snapshot(tabId, args);
    case 'click':
      return settled(tabId, () => click(tabId, args));
    case 'type':
      return settled(tabId, () => type(tabId, args));
    case 'press':
      return settled(tabId, async () => {
        await press(tabId, String(args.key ?? ''));
        return { pressed: true };
      });
    case 'screenshot':
      return screenshot(tabId, args);
    case 'eval':
      return evaluate(tabId, args);
    case 'console':
      return consoleRead(tabId, args);
    case 'network':
      return network(tabId, args);
    case 'upload':
      return settled(tabId, () => upload(tabId, args));
    case 'uploadCheck':
      return uploadCheck(tabId, args);
    default:
      throw new Error(`Unknown action ${action}`);
  }
}
