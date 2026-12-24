// Which Chrome tab is linked? Chrome's own "debugging this browser" bar shows in EVERY tab, so it
// can't say. A linked tab is put in a group per agent, workspace or window, and put back
// where it was when the link ends, however it ends (docs/browser-link.md §1.8).
//
// A link carries its `placement`: the window, the tab that was just before it (its index as a
// fallback), and the group it went into. Restoring only touches a tab still in that group: one the
// human has dragged elsewhere since is left where they put it. A tab already in a group of the
// human's own, a pinned tab, and a tab in a popup window are never grouped.
//
// Chrome groups on its own too: a tab opened from a grouped tab joins that group. A tab that joins
// its opener's agent is then ALREADY in our group (`joined`: ungrouped at the end, never moved), and
// one that doesn't join is taken straight back out (`releaseIfOurs`), or the group would show the
// agent a tab that isn't its.

const COLORS = ['blue', 'purple', 'cyan', 'green', 'orange', 'pink', 'yellow', 'red'];
/** How groups were titled before 0.2.5: still ours, and still swept. */
const LEGACY_PREFIX = 'maiTerm · ';
/** chrome.storage.local key: the titles of groups we made. The title no longer says a group is
 *  ours, and a link can end while Chrome keeps its group (§1.8). */
const TITLES = 'groupTitles';
const NONE = -1; // chrome.tabGroups.TAB_GROUP_ID_NONE

/** The same agent gets the same colour every time. */
function colorFor(maitermTabId) {
  let h = 0;
  for (const c of maitermTabId) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return COLORS[h % COLORS.length];
}

export function titleFor(link) {
  if (link.scope === 'workspace') return `Workspace · ${link.maitermTabName}`;
  if (link.scope === 'window') return `Window · ${link.maitermTabName}`;
  const tab = link.maitermTabName || 'agent';
  return link.maitermWorkspaceName ? `${link.maitermWorkspaceName}/${tab}` : tab;
}

async function recordedTitles() {
  const { [TITLES]: titles = [] } = await chrome.storage.local.get(TITLES);
  return titles;
}

/** How many titles are remembered, newest kept. A title is not forgotten when no group has it:
 *  a window reopened from History brings its group back later, and must still be swept. */
const TITLES_KEEP = 100;

/** Remember a title we gave a group, so a sweep can tell it from one of the human's. */
async function record(title) {
  const titles = await recordedTitles();
  if (titles[titles.length - 1] === title) return;
  const kept = [...titles.filter((t) => t !== title), title].slice(-TITLES_KEEP);
  await chrome.storage.local.set({ [TITLES]: kept });
}

/** Title a group and remember it. */
async function titleGroup(groupId, link, extra = {}) {
  const title = titleFor(link);
  await record(title);
  await chrome.tabGroups.update(groupId, { title, ...extra });
}

/** Whom a link's group is for: one agent, workspace or window of one maiTerm. */
const ownerKey = (l) => JSON.stringify([l.host, l.scope ?? 'tab', l.targetId ?? l.maitermTabId]);

/** The agent's live group in this window, from any of its other links. */
async function agentGroupIn(link, links, windowId) {
  const ids = new Set(
    links
      .filter((l) => l !== link && ownerKey(l) === ownerKey(link) && l.placement?.groupId != null)
      .map((l) => l.placement.groupId),
  );
  for (const id of ids) {
    const g = await chrome.tabGroups.get(id).catch(() => null);
    if (g && g.windowId === windowId) return g.id;
  }
  return undefined;
}

/** Every group one of our links put a tab in. */
function ourGroups(links) {
  return new Set(links.map((l) => l.placement?.groupId).filter((id) => id != null));
}

/**
 * Group a newly linked tab with its agent's other tabs in that window. Returns its placement, or
 * undefined when it isn't grouped. `carried`: the placement it had before (relinked, or moving
 * from another agent), which counts only while the tab is still in that group — once the human
 * has moved it, where they put it is its place now.
 */
export async function mark(link, links, carried) {
  try {
    const tab = await chrome.tabs.get(link.chromeTabId);
    if (tab.pinned) return undefined;
    const win = await chrome.windows.get(tab.windowId);
    if (win.type !== 'normal') return undefined;
    const agentGroup = await agentGroupIn(link, links, tab.windowId);

    const here = async () => {
      const before = tab.index > 0 ? (await chrome.tabs.query({ windowId: tab.windowId, index: tab.index - 1 }))[0] : undefined;
      return { windowId: tab.windowId, index: tab.index, afterTabId: before?.id ?? null };
    };
    let placement;
    if (carried && tab.groupId === carried.groupId) {
      // A joined tab was born in its opener's group and never had another place; moving it to
      // another agent's group moves it, so where it is now becomes the place to put it back.
      placement = carried.joined && carried.groupId !== agentGroup ? await here() : carried;
    } else if (tab.groupId !== NONE && tab.groupId === agentGroup) {
      // Chrome put it there itself (opened from one of the agent's tabs): it was never anywhere else.
      return { windowId: tab.windowId, groupId: agentGroup, joined: true };
    } else if (tab.groupId !== NONE) {
      return undefined; // the human's own group
    } else {
      placement = await here();
    }

    let groupId = agentGroup;
    if (groupId != null) {
      if (tab.groupId !== groupId) await retry(() => chrome.tabs.group({ groupId, tabIds: [tab.id] }));
    } else {
      groupId = await retry(() => chrome.tabs.group({ tabIds: [tab.id], createProperties: { windowId: tab.windowId } }));
      await titleGroup(groupId, link, { color: colorFor(link.targetId ?? link.maitermTabId) });
    }
    return { ...placement, groupId };
  } catch {
    // A tab that closed meanwhile, or a browser without tab groups: no marker, the link stands.
    return undefined;
  }
}

/**
 * One group per agent and window, as `mark` makes it. The human can break that by moving a group (or
 * a tab out of one) into a window that already has the agent's group: Chrome keeps two of the same
 * name. The ones that `arrived` (Chrome tab ids) join the group that was there; without any, the
 * smaller group joins the larger. A tab the human took out of the group stays out while it is in the
 * same window (pulled off the strip and dropped back there, it arrives too), and so does one dropped
 * into a group of their own.
 * Writes the new placements into `links` and says whether any changed. Throws Chrome's "cannot be
 * edited" while the human still holds a tab, before reading anything: where a tab passes on its way
 * (a window of its own, mid-drag) is not where they put it. Asking again is safe.
 */
export async function gather(links, arrived = new Set()) {
  let changed = false;
  for (const id of arrived) {
    const tab = await chrome.tabs.get(id).catch(() => null);
    if (!tab) continue;
    // To where it already is: changes nothing, and is refused during a drag.
    await chrome.tabs.move(id, { index: tab.index });
    break;
  }
  const windows = new Map((await chrome.windows.getAll({ windowTypes: ['normal'] })).map((w) => [w.id, new Map()]));
  const titles = new Map((await chrome.tabGroups.query({}).catch(() => [])).map((g) => [g.id, g.title]));
  for (const link of links) {
    const tab = await chrome.tabs.get(link.chromeTabId).catch(() => null);
    const owners = tab && !tab.pinned && windows.get(tab.windowId);
    if (!owners) continue;
    const key = ownerKey(link);
    owners.set(key, [...(owners.get(key) ?? []), { link, tab }]);
  }
  for (const [windowId, owners] of windows) {
    for (const members of owners.values()) {
      const groups = new Map();
      for (const m of members) {
        const id = m.tab.groupId;
        if (id === NONE || (id !== m.link.placement?.groupId && titles.get(id) !== titleFor(m.link))) continue;
        groups.set(id, [...(groups.get(id) ?? []), m]);
      }
      const loose = members.filter((m) => m.tab.groupId === NONE && arrived.has(m.tab.id) && m.link.placement?.windowId !== windowId);
      if (!groups.size) {
        // Put in a window without the group: its place in the other one is gone.
        for (const { link } of loose.filter((m) => m.link.placement)) {
          link.placement = undefined;
          changed = true;
        }
        continue;
      }
      const stayed = (ms) => ms.some((m) => !arrived.has(m.tab.id));
      const [keep] = [...groups].sort(([, a], [, b]) => stayed(b) - stayed(a) || b.length - a.length)[0];
      const joining = [...members.filter((m) => m.tab.groupId !== keep && groups.has(m.tab.groupId)), ...loose];
      if (joining.length) await chrome.tabs.group({ groupId: keep, tabIds: joining.map((m) => m.tab.id) });
      for (const { link } of [...groups.get(keep), ...joining]) {
        const p = link.placement;
        if (p?.groupId === keep && p.windowId === windowId) continue;
        // Moved here by the human: the place it had in the other window is gone.
        link.placement = p?.windowId === windowId ? { ...p, groupId: keep } : { windowId, groupId: keep, joined: true };
        changed = true;
      }
    }
  }
  return changed;
}

/** Chrome refuses tab edits while the human is dragging a tab ("Tabs cannot be edited right
 *  now"): wait and try again, or a link ending mid-drag would leave its tab in the group. */
export const heldByHuman = (e) => /cannot be edited/i.test(String(e?.message ?? e));

async function retry(fn) {
  for (let i = 0; ; i++) {
    try {
      return await fn();
    } catch (e) {
      if (i >= 10 || !heldByHuman(e)) throw e;
      await new Promise((r) => setTimeout(r, 300));
    }
  }
}

/** Out of its group; Chrome pulls a tab moved between two members of a group back into it. */
async function ungroupFully(tabId) {
  await retry(() => chrome.tabs.ungroup(tabId));
  const t = await chrome.tabs.get(tabId);
  if (t.groupId !== NONE) await retry(() => chrome.tabs.ungroup(tabId));
}

/** The link ended: out of the group, and back after the tab it followed (else its old index). */
export async function unmark(link) {
  const p = link.placement;
  if (!p) return;
  try {
    const tab = await chrome.tabs.get(link.chromeTabId);
    if (tab.groupId !== p.groupId) return; // the human moved it; leave it where they put it
    await retry(() => chrome.tabs.ungroup(tab.id));
    if (p.joined || tab.windowId !== p.windowId) return;
    const after = p.afterTabId != null ? await chrome.tabs.get(p.afterTabId).catch(() => null) : null;
    let index;
    if (p.afterTabId == null) index = 0;
    else if (after && after.windowId === p.windowId) {
      const now = await chrome.tabs.get(tab.id);
      index = after.index < now.index ? after.index + 1 : after.index;
    } else index = p.index;
    await retry(() => chrome.tabs.move(tab.id, { index }));
    // Landed between two of the agent's remaining tabs: Chrome regroups it, so take it out again.
    const moved = await chrome.tabs.get(tab.id);
    if (moved.groupId !== NONE) await ungroupFully(tab.id);
  } catch {
    // Closed: nothing to put back.
  }
}

/** A tab opened from one of our tabs that did NOT join its agent: Chrome grouped it with the
 *  opener, which would show it as the agent's. Take it out. */
export async function releaseIfOurs(tab, links) {
  try {
    const t = await chrome.tabs.get(tab.id);
    if (t.groupId !== NONE && ourGroups(links).has(t.groupId)) await ungroupFully(t.id);
  } catch {
    // Closed already.
  }
}

/** Groups no link owns: a link ended while Chrome kept its group (the browser closed with the
 *  worker asleep, an older extension's links were cleared). Their places are lost; they are at least
 *  ungrouped. `waiting`: links waiting for their tab after a restart, whose groups are left alone,
 *  since the group's title is how a restored tab is told apart from another at the same address. */
export async function sweepOrphans(links, waiting = []) {
  try {
    const owned = ourGroups(links);
    const spared = new Set(waiting.map(titleFor));
    // By title, not id: a browser restart gives the groups it restores new ids.
    const ours = new Set(await recordedTitles());
    for (const g of await chrome.tabGroups.query({})) {
      if (owned.has(g.id) || spared.has(g.title) || !(ours.has(g.title) || g.title?.startsWith(LEGACY_PREFIX))) continue;
      const tabs = await chrome.tabs.query({ groupId: g.id });
      if (tabs.length) await chrome.tabs.ungroup(tabs.map((t) => t.id));
    }
  } catch {
    // No tab groups here.
  }
}

/** Its agent tab was reloaded, renamed or moved to another workspace: the group's title follows. */
export async function retitle(link) {
  const id = link.placement?.groupId;
  if (id == null) return;
  await titleGroup(id, link).catch(() => {});
}
