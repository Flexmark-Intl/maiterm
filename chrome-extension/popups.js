// A password manager's popup must not lock the agent out (docs/browser-link.md §4). It is a frame of
// the manager's own extension inside the page, and Chrome lets no extension debug a tab that holds
// another's frame. Script injection has no such rule, so: while an agent acts, the page's fields carry
// 1Password's own "ignore this field" mark (nothing opens on them), and a popup already up is closed.
// Nothing here reads a popup or clicks in one, and one that needs the human is never taken.

/** Chrome Web Store ids (1Password also in Edge's store). Any other extension's frame is left alone:
 *  the human may be using it, and nothing says removing it is harmless. */
const PASSWORD_MANAGERS = [
  'aeblfdkhhhdcdjpifhhbdiojplfjncoa', // 1Password
  'khgocmkkpikpnmmkgmdnfckapcdkgfaf', // 1Password Beta
  'dppgmdbiimibapkepcbdbmkaabgiofem', // 1Password, Edge
  'nngceckbapebfimnlniiiahkandclblb', // Bitwarden
  'hdokiejnpimakedhajhdlcegeplioahd', // LastPass
  'fdjamakpfbbddfjaooikfcpapjohcfmg', // Dashlane
  'ghmbeldphafepmbegfdlkpapadhbakde', // Proton Pass
  'bfogiafebfohielmmehodmfbbebbbpei', // Keeper
];

/** An injection answers only once every frame has run it, and a hung one never does. */
const INJECT_MS = 1000;

/** Run `func` in every frame of the tab it may run in. Never throws: a page that can't be injected
 *  (a file without file access, an error page) is left to the debugger. */
async function inPage(tabId, func, args) {
  let timer;
  const late = new Promise((resolve) => (timer = setTimeout(resolve, INJECT_MS, [])));
  const run = chrome.scripting.executeScript({ target: { tabId, allFrames: true }, func, args, injectImmediately: true })
    .then((r) => r.map((x) => x.result).filter(Boolean), () => []);
  try {
    return await Promise.race([run, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** tabId → agent actions running there: the first to end must not lift the marks under another. */
const acting = new Map();
const MARK_MS = 35000; // longer than any action, for a worker that dies: the page lifts them itself
const LIFT_MS = 1500;

/** Mark the page's fields "1Password, ignore this" while an action runs. The fields, never the page:
 *  1Password reads a mark on `<body>` when it starts, and when it looks a sign-in button over (once),
 *  and would then not work there for the human either. Returns the call that ends it. */
export async function hush(tabId) {
  acting.set(tabId, (acting.get(tabId) ?? 0) + 1);
  await inPage(tabId, markFields, [MARK_MS, true]);
  return () => {
    const left = acting.get(tabId) - 1;
    if (left > 0) return acting.set(tabId, left);
    acting.delete(tabId);
    inPage(tabId, markFields, [LIFT_MS, false]);
  };
}

function markFields(ms, more) {
  const marked = (globalThis.maitermMarked ??= new Set());
  if (more) {
    const visit = (root) => {
      for (const el of root.querySelectorAll('*')) {
        if (/^(input|textarea)$/.test(el.localName) && !el.hasAttribute('data-1p-ignore')) {
          el.setAttribute('data-1p-ignore', '');
          marked.add(el);
        }
        if (el.shadowRoot) visit(el.shadowRoot);
      }
    };
    visit(document);
  }
  clearTimeout(globalThis.maitermLift);
  globalThis.maitermLift = setTimeout(() => {
    for (const el of marked) el.removeAttribute('data-1p-ignore');
    marked.clear();
  }, ms);
}

/** Close password managers' popups in the page. Left for the human, whoever looks at the tab: one they
 *  have clicked into, 1Password's own dialog, and a notice that blocks the page until they answer.
 *  With one of those there, nothing is touched. Resolves to {removed, busy}: whether they were closed,
 *  and whether one is the human's. */
export async function clearPopups(tabId) {
  // Looked for first: a page without one is not touched. In every frame, since the field with the
  // focus can be in another than the popup.
  const there = await inPage(tabId, popupsIn, [PASSWORD_MANAGERS, false]);
  const busy = there.some((f) => f.busy);
  if (busy || !there.some((f) => f.count)) return { removed: false, busy };
  await inPage(tabId, popupsIn, [PASSWORD_MANAGERS, true]);
  return { removed: true, busy };
}

/** Runs in the page: how many popups there are and whether one is the human's, or (`close`) closes them. */
async function popupsIn(ids, close) {
  const theirs = (f) => ids.some((id) => f.src.startsWith(`chrome-extension://${id}/`));
  /** The elements holding a manager's frame. */
  const find = (root, out = []) => {
    for (const el of root.querySelectorAll('*')) {
      // Chrome throws on anything else (an <svg>).
      if (!(el instanceof HTMLElement)) continue;
      if (el instanceof HTMLIFrameElement && theirs(el)) out.push(el);
      const shadow = chrome.dom.openOrClosedShadowRoot(el);
      if (!shadow) continue;
      // The manager's own element around its frame (closed, so not one of the page's open components).
      if (!el.shadowRoot && [...shadow.querySelectorAll('iframe')].some(theirs)) out.push(el);
      else find(shadow, out);
    }
    return out;
  };
  if (!close) {
    const all = find(document);
    // The page's own content, all of it made unusable until they answer.
    const rest = [...(document.body?.children ?? [])].filter((c) => !c.localName.startsWith('com-1password-'));
    const pageBlocked = rest.length > 0 && rest.every((c) => c.hasAttribute('inert'));
    const busy = all.some((el) => el.localName === 'com-1password-modal'
      || (pageBlocked && el.localName === 'com-1password-notification')
      // Focus inside a frame or a shadow root shows as the element around it.
      || el.getRootNode().activeElement === el);
    return { count: all.length, busy };
  }
  // 1Password closes its menu when focus goes elsewhere, and then knows it is closed: taken out from
  // outside, it would believe it open and never open it again. Told so beside the focused field, not
  // at it, and still inside a dialog that keeps focus in.
  let at = document.activeElement;
  while (at?.shadowRoot?.activeElement) at = at.shadowRoot.activeElement;
  (at?.parentElement ?? document.body)?.dispatchEvent(new FocusEvent('focusin', { bubbles: true, composed: true }));
  await new Promise((r) => setTimeout(r, 80));
  for (const el of find(document)) el.remove();
}
