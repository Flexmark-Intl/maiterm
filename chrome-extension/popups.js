// A password manager's popup must not lock the agent out (docs/browser-link.md §4). It is a frame of
// the manager's own extension inside the page, and Chrome lets no extension debug a tab that holds
// another's frame. Script injection has no such rule, so: while an agent acts, the page carries the
// manager's own "ignore this page" mark (nothing opens), and a popup already up is taken out.
// Nothing here reads a popup or clicks in one.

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

/** Mark the page "1Password, ignore this" for `ms`, or until called again (`renew`: only a page already
 *  marked). The page lifts it itself, so a worker that dies can't leave the human without 1Password.
 *  A page still loading is not marked, nor one an action just loaded: 1Password reads the mark while
 *  it starts too, and would then not work there for the human either. */
export async function hush(tabId, ms, { renew = false } = {}) {
  await inPage(tabId, (ms, renew) => {
    if (renew && !globalThis.maitermHush) return;
    const body = document.body;
    if (!body || document.readyState !== 'complete') return;
    // The page's own mark: not ours to lift.
    if (body.hasAttribute('data-1p-ignore') && !globalThis.maitermHush) return;
    body.setAttribute('data-1p-ignore', '');
    clearTimeout(globalThis.maitermHush);
    globalThis.maitermHush = setTimeout(() => {
      globalThis.maitermHush = 0;
      body.removeAttribute('data-1p-ignore');
    }, ms);
  }, [ms, renew]);
}

/** Take password managers' popups out of the page. `inUse`: the human is on this tab, so one they have
 *  clicked into stays. Resolves to {removed, busy}: how many went, and whether one was left for that. */
export async function clearPopups(tabId, { inUse = false } = {}) {
  const found = await inPage(tabId, (ids, inUse) => {
    let removed = 0;
    let busy = false;
    const theirs = (f) => ids.some((id) => f.src.startsWith(`chrome-extension://${id}/`));
    const visit = (root) => {
      for (const el of root.querySelectorAll('*')) {
        const shadow = chrome.dom.openOrClosedShadowRoot(el);
        if (!shadow && !(el instanceof HTMLIFrameElement && theirs(el))) continue;
        // The manager's own element around its frame (closed, so not one of the page's open
        // components): it goes whole, and the manager puts it back when it next has something to show.
        const own = shadow && !el.shadowRoot && [...shadow.querySelectorAll('iframe')].some(theirs);
        if (shadow && !own) {
          visit(shadow);
          continue;
        }
        // Focus inside a frame or a shadow root shows as the element around it.
        if (inUse && el.getRootNode().activeElement === el) busy = true;
        else {
          el.remove();
          removed++;
        }
      }
    };
    visit(document);
    return { removed, busy };
  }, [PASSWORD_MANAGERS, inUse]);
  return { removed: found.reduce((n, f) => n + f.removed, 0), busy: found.some((f) => f.busy) };
}
