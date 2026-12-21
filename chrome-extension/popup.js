// The popup: the ONE place the human links a tab (docs/browser-link.md §1.1) — on the Chrome tab
// being linked, they choose an agent tab, workspace or window. Agent tabs are listed most
// recently used first, each window's front tab on top (maiTerm orders them).

const $ = (id) => document.getElementById(id);
const ask = (msg) => chrome.runtime.sendMessage(msg);

const RUNTIME = { claude: 'Claude', codex: 'Codex', gemini: 'Gemini' };

let chromeTab;
let groups = [];
let scope = 'tab';

function targetLabel(link) {
  const name = link.maitermTabName ?? 'an agent tab';
  if (link.scope === 'workspace') return `Workspace · ${name}`;
  if (link.scope === 'window') return `Window · ${name}`;
  return link.maitermWorkspaceName ? `${link.maitermWorkspaceName}/${name}` : name;
}

function accessText(kind) {
  const who = kind === 'workspace' || kind === 'window'
    ? `Current and future eligible agents in this ${kind}`
    : 'Only the selected agent';
  return `${who} can control this page as you and read its console and network logs. Popups it opens for agents share the same access.`;
}
/** Just linked: the purpose box takes the keyboard, since writing one is the next step. */
let justLinked = false;
/** The purpose box on screen: its input, what was last sent, and its pending save. Dropped (the
 *  pending save cancelled) whenever the popup redraws, so a note typed for one link can't land
 *  on the tab after it is unlinked or linked elsewhere. */
let purposeBox = null;

function dropPurposeBox() {
  if (purposeBox) clearTimeout(purposeBox.timer);
  purposeBox = null;
}

// The popup closes the moment it loses focus: whatever wasn't sent yet goes now.
addEventListener('pagehide', () => {
  const b = purposeBox;
  if (!b) return;
  clearTimeout(b.timer);
  if (b.input.value.trim() !== b.sent.trim()) ask({ type: 'setPurpose', chromeTabId: b.chromeTabId, purpose: b.input.value });
});

function el(tag, attrs = {}, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === 'class') n.className = v;
    else if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v);
  }
  for (const c of children) if (c != null) n.append(c);
  return n;
}

function showError(text) {
  $('error').textContent = text;
  $('error').hidden = !text;
}

function instanceLine(i) {
  const label = i.instance ?? (i.host.endsWith('_dev') ? 'maiTerm (dev)' : 'maiTerm');
  const [cls, words] = {
    connected: ['connected', 'connected'],
    connecting: ['waiting', 'connecting…'],
    not_running: ['off', 'not running'],
    disconnected: ['waiting', 'reconnecting…'],
    refused: ['off', i.error ?? 'refused'],
  }[i.status] ?? ['off', i.status];
  return el('div', { class: 'instance' }, el('span', { class: `dot ${cls}` }), `${label} — ${words}`);
}

async function render() {
  dropPurposeBox();
  showError('');
  [chromeTab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const state = await ask({ type: 'state' });
  const known = state.instances.filter((i) => i.status !== 'not_installed');

  $('instances').replaceChildren(...known.map(instanceLine));
  drawLinked(state.links);
  drawWaiting(state.pending ?? []);
  drawPaused(state.paused);
  drawSwitches(state.tabRequests, state.focus, known.length > 0);
  drawAll(state.links.length + (state.pending ?? []).length);
  if (!known.length) {
    $('current').replaceChildren(
      el('p', { class: 'hint' }, 'maiTerm isn’t set up for this browser yet. In maiTerm, open Preferences → Chrome extension and turn it on, then open this again.'),
    );
    $('picker').hidden = true;
    return;
  }

  const link = state.links.find((l) => l.chromeTabId === chromeTab?.id);
  if (link) {
    const where = state.instances.find((i) => i.host === link.host)?.instance ?? 'maiTerm';
    $('current').replaceChildren(
      el(
        'div',
        { class: 'card' },
        el('span', { class: 'label' }, `Linked · ${where}`),
        el('span', { class: 'name' }, targetLabel(link)),
        link.handle
          ? el('span', { class: 'meta' }, [`Handle ${link.handle}`, link.openedBy ? `opened by ${link.openedBy}` : null].filter(Boolean).join(' · '))
          : null,
        purposeField(link),
        el('span', { class: 'hint' }, `${accessText(link.scope)} Chrome’s debugging bar appears in every tab. Only linked tabs are attached. Closing the bar pauses agents until you press Resume here: your links are kept.`),
        el('button', { class: 'primary', onclick: unlink }, link.targetId ? 'Unlink for everyone' : 'Unlink'),
      ),
    );
    $('picker').hidden = true;
    if (justLinked) $('purpose').focus();
    justLinked = false;
    return;
  }

  // Linked to an agent before Chrome restarted, and not matched to a tab on its own (two tabs at
  // the same address): the human says this is the one.
  const back = (state.pending ?? []).filter((p) => p.url === (chromeTab?.url || chromeTab?.pendingUrl));
  $('current').replaceChildren(...back.map((p) =>
    el(
      'div',
      { class: 'card' },
      el('span', { class: 'label' }, 'Linked before Chrome restarted'),
      el('span', { class: 'name' }, targetLabel(p)),
      el('span', { class: 'meta' }, [p.handle ? `Handle ${p.handle}` : null, p.purpose ? `for “${p.purpose}”` : null].filter(Boolean).join(' · ')),
      el('button', { class: 'primary', onclick: () => linkBack(p) }, `Link this tab back${p.handle ? ` as ${p.handle}` : ''}`),
    )));
  if (!known.some((i) => i.status === 'connected')) {
    $('picker').hidden = true;
    return;
  }
  const r = await ask({ type: 'listTabs' });
  groups = r.groups ?? [];
  $('picker').hidden = false;
  $('scopes').hidden = !groups.some((g) => g.targets);
  chooseScope('tab');
}

/** What this tab is for, in the human's words: the agent reads it to tell its tabs apart. Saved
 *  when the field is left or on Enter. */
function purposeField(link) {
  const status = el('span', { class: 'saved', 'aria-live': 'polite' });
  const input = el('input', {
    id: 'purpose',
    type: 'text',
    maxlength: '200',
    placeholder: 'e.g. staging admin, signed in as support',
    autocomplete: 'off',
    spellcheck: 'false',
  });
  input.value = link.purpose ?? '';
  const box = { input, sent: input.value, timer: undefined, chromeTabId: chromeTab.id };
  purposeBox = box;
  const save = async () => {
    if (purposeBox !== box) return;
    // What is sent now, not what the box holds when the answer comes back: they may type on.
    const sending = input.value;
    if (sending.trim() === box.sent.trim()) return;
    const before = box.sent;
    box.sent = sending;
    const r = await ask({ type: 'setPurpose', chromeTabId: box.chromeTabId, purpose: sending });
    if (purposeBox !== box) return;
    if (r?.error) {
      if (box.sent === sending) box.sent = before;
      return showError(r.error);
    }
    status.textContent = sending.trim() ? 'Saved' : 'Cleared';
  };
  // Saved as they type: the popup closes the moment it loses focus, before a change event.
  input.addEventListener('input', () => {
    clearTimeout(box.timer);
    box.timer = setTimeout(save, 500);
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      clearTimeout(box.timer);
      save();
    }
  });
  return el(
    'label',
    { class: 'purpose' },
    el('span', { class: 'label' }, 'What is this tab for?'),
    input,
    el('span', { class: 'hint' }, 'Optional. Agents use this note to tell linked tabs apart.'),
    status,
  );
}

/** Every linked tab, from any page: which ones they are, and a way to get to each. */
function drawLinked(links) {
  const others = links.filter((l) => l.chromeTabId !== chromeTab?.id);
  $('linked').hidden = !others.length;
  if (!others.length) return;
  $('linked').replaceChildren(
    el('h2', {}, 'Linked tabs'),
    ...others.map((l) =>
      el(
        'button',
        { class: 'tab', onclick: () => goTo(l.chromeTabId) },
        el('span', { class: 'name' }, l.title || l.url || 'A linked tab'),
        el('span', { class: 'meta' }, [targetLabel(l), l.handle, l.purpose ? `for “${l.purpose}”` : null].filter(Boolean).join(' · ')),
      ),
    ),
  );
}

/** Links waiting for their tab since Chrome restarted. Each one comes back by itself when its
 *  tab is restored, unless two tabs are at its address. */
function drawWaiting(pending) {
  $('waiting').hidden = !pending.length;
  if (!pending.length) return;
  $('waiting').replaceChildren(
    el('h2', {}, 'Waiting for their tabs'),
    el('p', { class: 'hint' }, 'Linked before Chrome restarted. Open the page and link it back here, or it is forgotten 10 minutes after the restart.'),
    ...pending.map((p) =>
      el(
        'div',
        { class: 'tab waiting' },
        el('span', { class: 'name' }, p.title || p.url),
        el('span', { class: 'meta' }, [targetLabel(p), p.handle, p.url].filter(Boolean).join(' · ')),
        el('button', { onclick: () => forgetPending(p) }, 'Forget'),
      ),
    ),
  );
}

/** The human closed Chrome's debugging bar: agents wait for this Resume. */
function drawPaused(paused) {
  $('paused').hidden = !paused;
  if (!paused) return;
  $('paused').replaceChildren(
    el(
      'div',
      { class: 'card paused' },
      el('span', { class: 'label' }, 'Paused'),
      el('span', { class: 'name' }, 'Agents can’t use your linked tabs'),
      el('span', { class: 'hint' }, 'You closed Chrome’s debugging bar, so maiTerm let go of your tabs. Your links are kept. After Resume, the bar comes back the next time an agent works in a tab.'),
      el('button', { class: 'primary', onclick: resume }, 'Resume'),
    ),
  );
}

/** Drop every link at once, with no Resume: a second click confirms. */
function drawAll(count) {
  $('all').hidden = !count;
  if (!count) return;
  let armed = false;
  let timer;
  const button = el('button', {
    class: 'danger',
    onclick: async () => {
      if (!armed) {
        armed = true;
        button.textContent = 'Click again to unlink every tab';
        timer = setTimeout(() => {
          armed = false;
          button.textContent = 'Disconnect all';
        }, 4000);
        return;
      }
      clearTimeout(timer);
      dropPurposeBox();
      const r = await ask({ type: 'disconnectAll' });
      if (r?.error) return showError(r.error);
      await render();
    },
  }, 'Disconnect all');
  $('all').replaceChildren(button, el('p', { class: 'hint' }, 'Unlinks every tab, for every agent, and forgets links waiting since a restart.'));
}

/** Quick switches, flipped often: what agents may ask for (docs/browser-link.md §4.2). */
function drawSwitches(tabRequests, focus, shown) {
  $('switches').hidden = !shown || !tabRequests;
  if ($('switches').hidden) return;
  const row = (key, label, hint, group = 'tabRequests', values = tabRequests) => {
    const input = el('input', { type: 'checkbox' });
    input.checked = values[key] === true;
    input.addEventListener('change', async () => {
      const r = await ask(group === 'focus' ? { type: 'setFocus', focus: { [key]: input.checked } } : { type: 'setTabRequests', tabRequests: { [key]: input.checked } });
      if (r?.error) {
        input.checked = !input.checked;
        showError(r.error);
      }
    });
    return el('label', { class: 'switch' }, input, el('span', {}, el('span', { class: 'name' }, label), el('span', { class: 'hint' }, hint)));
  };
  $('switches').replaceChildren(
    el('h2', {}, 'Agents may'),
    row('find', 'Find my tabs and ask to link them', 'Searches the titles and addresses of your open tabs. You approve each link in maiTerm.'),
    row('newTab', 'Ask to open a new linked tab', 'You approve it in maiTerm before it opens.'),
    ...(focus
      ? [
          el('h2', {}, 'Bring the tab to the front'),
          row('onLink', 'When a tab is linked', 'When you approve an agent’s request, or a linked page opens one (a sign-in popup).', 'focus', focus),
          row('onActivity', 'Whenever an agent clicks, types or navigates in it', 'Takes you away from what you’re doing each time.', 'focus', focus),
        ]
      : []),
  );
}

async function resume() {
  const r = await ask({ type: 'resume' });
  if (r?.error) return showError(r.error);
  await render();
}

async function linkBack(p) {
  const r = await ask({ type: 'linkBack', key: p.key, chromeTabId: chromeTab.id });
  if (r?.error) return showError(r.error);
  await render();
}

async function forgetPending(p) {
  const r = await ask({ type: 'forgetPending', key: p.key });
  if (r?.error) return showError(r.error);
  await render();
}

async function goTo(chromeTabId) {
  try {
    const t = await chrome.tabs.update(chromeTabId, { active: true });
    await chrome.windows.update(t.windowId, { focused: true });
    window.close();
  } catch (e) {
    if (/no tab with (?:given )?id|no target with given id/i.test(String(e?.message ?? e))) {
      await ask({ type: 'unlink', chromeTabId, reason: 'closed' }).catch(() => {});
      await render();
      showError('That Chrome tab is no longer open and has been unlinked.');
      return;
    }
    showError(String(e?.message ?? e));
  }
}

function chooseScope(next) {
  scope = next;
  showError('');
  for (const button of $('scopes').querySelectorAll('button')) {
    button.setAttribute('aria-pressed', String(button.dataset.scope === scope));
  }
  $('access').textContent = accessText(scope);
  $('filter').value = '';
  $('filter').placeholder = scope === 'tab' ? 'Filter agent tabs' : `Filter ${scope}s`;
  drawGroups();
  $('filter').focus();
}

for (const button of $('scopes').querySelectorAll('button')) {
  button.addEventListener('click', () => chooseScope(button.dataset.scope));
}

function drawGroups() {
  const q = $('filter').value.trim().toLowerCase();
  const multi = groups.length > 1;
  const out = [];
  for (const g of groups) {
    const entries = scope === 'tab' ? g.tabs : (g.targets ?? []).filter((t) => t.scope === scope);
    const tabs = entries.filter((t) => !q || [t.name, t.workspace, t.window].join(' ').toLowerCase().includes(q));
    if (!tabs.length && !g.error) continue;
    out.push(
      el(
        'div',
        { class: 'group' },
        multi ? el('h2', {}, g.instance) : null,
        ...tabs.map((t) => {
          const linked = t.linked ?? [];
          const meta = scope !== 'tab' ? [
            scope === 'workspace' ? t.window : null,
            `Agents · ${t.agents}`,
          ] : [
            RUNTIME[t.runtime] ?? t.runtime,
            g.windows > 1 ? `${t.workspace} · ${t.window}` : t.workspace,
            linked.length ? `${linked.length} linked tab${linked.length > 1 ? 's' : ''}` : null,
          ];
          return el(
            'button',
            { class: 'tab', onclick: () => doLink(g.host, t) },
            el('span', { class: 'name' }, t.name, t.front ? el('span', { class: 'front' }, 'in front') : null),
            el('span', { class: 'meta' }, meta.filter(Boolean).join(' · ')),
          );
        }),
      ),
    );
    if (g.error) out.push(el('p', { class: 'error' }, `${g.instance}: ${g.error}`));
  }
  const kind = scope === 'tab' ? 'agent tab' : scope;
  if (!out.length) out.push(el('p', { class: 'hint' }, q ? `No ${kind} matches.` : `No ${kind}s are open in maiTerm.`));
  $('groups').replaceChildren(...out);
}

async function doLink(host, target) {
  const r = await ask({
    type: 'link',
    host,
    target: { scope: target.scope ?? 'tab', id: target.id, name: target.name, workspace: target.workspace },
    chromeTab: { id: chromeTab.id, title: chromeTab.title, url: chromeTab.url },
  });
  if (r?.error) return showError(r.error);
  justLinked = true;
  await render();
}

async function unlink() {
  dropPurposeBox();
  const r = await ask({ type: 'unlink', chromeTabId: chromeTab.id });
  if (r?.error) return showError(r.error);
  await render();
}

$('filter').addEventListener('input', drawGroups);
render().catch((e) => showError(String(e?.message ?? e)));
