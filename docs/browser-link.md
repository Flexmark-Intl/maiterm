# Browser link — an agent diagnoses and drives the Chrome tabs its human linked (2026-10-20)

A maiTerm agent tab can be linked to tabs in the human's own Chrome (or Brave, Edge, Arc — any
Chromium browser), and the agent then diagnoses and drives them over MCP: its console
errors and network requests, the page itself, and clicking, typing and navigating in it. It is the human's real browser with its real logins, not a separate
automation profile, which is why the extension route was chosen over `--remote-debugging-port`
(Chrome refuses remote debugging on the default profile, so that route gets an empty one).

```
agent ─MCP─▶ maiTerm (Rust, browser_link/) ─WebSocket 127.0.0.1─▶ extension ─chrome.debugger─▶ the linked tab
```

The extension lives in this repo (`chrome-extension/`, plain MV3 JavaScript, no build step) and
is versioned on its own (`chrome-extension/manifest.json`, tags `ext-v*`).

## 1. Rules

1. **Only the human links.** A link is made by a click in the extension's popup, on the Chrome
   tab being linked, or by the human approving an agent's `browserRequestTabs` card (§4.2). No MCP
   tool creates, moves or widens a link by itself, and an approved request never MOVES a tab
   another destination holds. An agent that has no link finds the page with `browserFindTabs` and
   asks for it, or asks its human. The one exception is a tab a linked page OPENS (§1.6), which
   comes from a page the human already handed over.
2. **An agent drives only its own links.** Every browser tool acts on the links of the CALLING
   tab, from its stated identity (`OWN_TAB_ONLY_TOOLS` + `PEER_ADDRESSING_TOOLS`): there is no
   `chromeTabId` argument, an explicit `tabId` naming another tab is refused, and `tab` is a
   handle among the caller's OWN links.
3. **A Chrome tab has one destination.** Each agent tab, workspace or window can hold up to eight links.
   A private link gets a handle, `b1`, `b2`…, never reused within its maiTerm tab, so a stale handle fails
   instead of reaching another page. Linking a Chrome tab again moves it; the agent that lost it
   is told. A tool without `tab` acts on the agent's CURRENT tab (`Registry.current`): set by its
   first link the human makes (never a re-announced one) and by naming a tab, and by nothing else — a tab the human links beside it, or one
   that joins, must not become where an untargeted click lands. When the current tab goes and
   several remain (or maiTerm restarted), an untargeted call is refused until the agent names one.
   Refs carry their tab (`b1:e42`, written by the snapshot), so a ref always acts where it was read.
   Handles are never reused: the extension keeps each agent tab's highest handle
   (`handleFloors`, sent on `hello`), since a maiTerm restart empties the counter.
   What changed that the agent didn't do (a tab joined, closed, moved, was unlinked, got a new
   purpose) is held and handed over as `linked_tabs_changed` on its next browser tool call.
   **Several tabs usually have different jobs, and agents loaded pages into the wrong one**
   (2026-10-27), so: the human may write what each tab is for in the popup (`purpose`, ≤200
   chars, one line; it stays with the Chrome tab through a relink or a move). It is the human's
   own words, so unlike a title it goes into the unasked notice (§6), and into `browserStatus`,
   every refusal list and the snapshot/screenshot head. `browserNavigate` without `tab` is
   REFUSED while the agent holds two or more, with each tab's handle, purpose and site: the
   current tab is just the last one named, and a navigation there is how a tab kept for one
   job ends up showing another's. Loading a site another of the agent's tabs already has open,
   into a tab that isn't on it, answers with a `warning` naming that tab and the URL to go back
   to (after the fact: the page has loaded; it isn't refused, since two tabs on one site is
   legitimate — two users of a chat app).

   **Sharing (extension 0.3.0).** A shared link names a stable workspace or window id.
   All eligible agents in it, including future arrivals, can use the same page and logs.
   Eligibility matches the individual picker, including Hive Queens and excluding workers,
   shells and stack services. Workspace links follow workspace moves. Window links stay
   with the window. Empty destinations keep their links. Closing a destination ends its links.
   The backend refreshes members before every browser tool call and on the five-second
   UI tick. It also checks live membership when sending a command and composing prompt context.
   Shared handles (`s1`, `s2`…) are unique across the app. Each agent has its own current
   handle across private and shared links. Snapshot refs like `s1:e42` use the same rules
   as private refs. A second command to a busy shared page fails so its caller can recheck
   the page. The shared Chrome group title is `Workspace · <name>` or `Window · <name>`.
   Unlinking ends access for everyone.

4. **The human can always see and stop it.** Chrome's own "started debugging this browser" bar
   shows while a linked tab is attached — in EVERY tab of every window (Chrome's choice: it is
   browser-wide, no extension can scope or hide it; only Chrome's `--silent-debugger-extension-api`
   flag does). So every surface that mentions it says it is browser-wide and that only linked
   tabs are attached, or a human reads it as "it took all my tabs". Cancelling that bar detaches
   every session (`canceled_by_user`, once per attached tab) and PAUSES every link (Darryl,
   2026-12-20: he closes it for a live Zoom training and wants his links back after): the links,
   handles and console/network record are kept, nothing attaches again until the human presses
   **Resume** in the popup (re-attaching silently would overrule them, and brings the bar
   straight back), and every agent command but the human's `reveal` is refused with the
   extension's own sentence (`PAUSED` in driver.js) — checked once in `onFrame` (covering
   `uploadChunk` and a `chrome://` navigate, which need no debugger) and again in
   `ensureAttached`, so an action already running can't re-attach (an attach that lands after the
   pause is detached at once). The pause is one flag for the whole browser in
   `chrome.storage.local` (`paused`), so it holds through a restart; the badge turns amber while
   it holds. Rust is not told: an agent learns on its next command. **Disconnect all** in the
   popup is the other answer ("close all connections, drop them, without resume"): every link
   ends as an unlink, links waiting since a restart are forgotten, and the pause is cleared.
   Closing a Chrome tab unlinks it. The extension stays attached for the
   life of a link, by decision (2026-10-22): idle-detach would hide the bar but lose the console
   and network record of a bug the human reproduces themselves.
5. **Links are in memory in maiTerm; the extension keeps them.** Nothing is persisted on a `Tab`.
   The extension keeps its links in `chrome.storage.local` and re-announces them on every
   (re)connect; maiTerm accepts a re-announced link only for a maiTerm destination that still
   exists, and `hello` gives it back its handle without telling the agent it is new.
   **A browser restart** gives every tab a new id and fires no `tabs.onRemoved` (measured in
   Chrome for Testing: `Browser.close` and a kill alike). At a FRESH session (an empty
   `chrome.storage.session`, the `alive` marker missing: Chrome empties it at browser start and at
   an extension update or reload, never otherwise) the extension tells the two apart by tab ids:
   Chromium never gives an id out twice in a profile (measured: the ids after a restart carry on
   past the last session's), so it keeps the ids open lately (`openTabIds`, refreshed every 30 s)
   and a restart is when none of them is open. After an update or reload every link stays exactly
   as it was, group and place included, and nothing is matched (review 2026-12-20: judging by
   address or group title instead dropped a link whose tab the human had dragged out of its group,
   and matched a waiting link to a typed address mid-session). After a restart every link WAITS
   (`pendingLinks`, apart from `links`, so no prune, `hello` or `tabs.onRemoved` acts on an old id),
   and matching runs ONCE, at that moment, when the open tabs are exactly the ones Chrome restored
   (they exist with their address before the worker starts): a waiting link takes the tab at
   EXACTLY its address when it is its only candidate and no other waiting link's; tabs at one
   address are told apart by the restored group title ("workspace/agent tab"), and a matched link
   only ungroups at its end (`joined`: its old place went with the old ids). Anything left waits
   for the HUMAN (the popup offers "Link this tab back" on a tab at that address, and Forget) and
   gives up 10 minutes after the restart. Never automatically later: a tab the human opens or
   navigates to that address is not evidence (review found both a typed address and "its twin
   navigated away, so this one is the only candidate" taking a link), and a crash's "Restore
   pages?" tabs come back by the human's click. A link
   that comes back after `hello` went out reaches maiTerm by reconnecting (`hello` again); `link`
   would hand it a new handle and tell the agent "your human linked a tab". maiTerm ends every
   command on a closed socket, so that reconnect waits while a frame on that socket started under
   35 s ago is still running, or an upload's pieces arrived in that time (maiTerm gives up on a
   command after 30 s, so an older one is no longer waited for; each counts from its own start).
   `openTabIds` is written only inside `mutateLinks`, so the 30 s alarm at browser start can't record
   the new ids before the startup check reads the old ones. Turning the extension off and on also
   empties session storage; if none of the recorded tabs is open by then it reads as a restart. The groups of waiting
   links are spared by the orphan sweep, since their title is the tie-break.
   An update from 0.4.1 or older can't carry links over: they were in session storage, which the
   update empties. A maiTerm tab RELOAD carries its link to the new
   id (`browser_link::remap_tab`, called from `reloadTab`'s remaps). Every reload's old→new id is remembered (`Registry.renamed`), and both a re-announced
   link and the 5 s prune follow that chain, so a link that missed the remap (the extension was
   disconnected, or its `hello` was in flight) still reaches the reloaded tab.
6. **A tab a linked page opens inherits its scope and destination** (the extension,
   `webNavigation.onCreatedNavigationTarget`'s `sourceTabId` — NOT `tabs.onCreated`'s
   `openerTabId`, which names the tab in FRONT when a background tab opens one, i.e. exactly when
   an agent works in a tab the human isn't looking at): when it is a popup window (a sign-in window), or an action that can
   open a tab (click, type, press, navigate, eval — never a read) STARTED on the opener under 5 s
   ago, running or done: Chrome lets a page open a tab only within 5 s of a user action, and an
   action now runs on while the page settles, long enough to sweep up a tab the human opens. A tab the HUMAN opens from a linked page (a middle-click) stays theirs,
   even while the agent reads that page. maiTerm checks the opener's scope and id.
   An extension older than 0.2.0 (still running in a Chrome that hasn't reloaded it) keeps one tab
   per agent: maiTerm drops that agent's other links when it links one, as that extension does.
   The other way round, a maiTerm from before several tabs (3.11.0, the store's extension can be
   newer than the app) answers `hello` without `handles` and replaces an agent's tab on every
   link, so the extension joins nothing to it: a sign-in popup would take the human's tab.
8. **A linked tab is marked in Chrome's own tab strip** (`chrome-extension/marker.js`), because
   Chrome's debugging bar shows in every tab and says nothing about which one is linked: each
   agent's private tabs share a tab group per window, "<workspace>/<agent tab>" (the human's choice,
   2026-11-27; the tab name alone when the workspace is unknown; an unrenamed tab's name is its
   live title without the leading status glyph, and the title follows renames, title changes and
   moves between workspaces through `relinked`), in a colour fixed
   per agent. Every way a link ends (unlink or Disconnect all in the popup, unlink in maiTerm, the
   feature off, the agent tab closed, a reconnect maiTerm doesn't accept) ungroups it and PUTS IT
   BACK after the tab it followed (else at its old index) — the human asked for exactly that.
   Moving a link between agents carries the original placement. Never touched: a tab already in
   the human's own group (not grouped), pinned or popup-window tabs (not grouped), and a tab the
   human has since dragged out of our group, or to a window without one (ungrouped only, left where
   they put it). **One group per agent and window** (0.10.1, `gather`): a group or tab the human
   moves into a window that has the agent's group joins it (`tabs.onAttached`, asked again while
   they still hold it, since Chrome refuses edits mid-drag: only where they let go counts, not the
   window of its own a dragged tab passes through), and its old place is dropped (`joined`). A tab
   pulled out and dropped back in the same window stays out.
   Two groups of one agent in a window, as older versions left them, become one at worker start. Chrome groups on its own as well (a tab opened from a grouped tab joins that
   group), so: a joined tab already in the agent's group is recorded as `joined` (ungrouped in
   place at the end, never moved); any tab in one of our groups that isn't linked is taken out
   after 600 ms (checked on `onCreated` too — a tab created inside a group reports no change);
   and at worker start a group no link owns is ungrouped if its title is one we gave a group
   (`groupTitles` in `chrome.storage.local`, matched by title since a browser restart renumbers
   groups; the last 100 are kept, and a title is not dropped when no group has it, since a window
   reopened from History brings its group back later; a group the human titled themselves is
   never touched unless they gave it one of those exact titles) or the pre-0.2.5 "maiTerm · ", because
   a link can end while Chrome keeps its group (the browser closed with the worker asleep, a waiting
   link given up, and before 0.5.0 every restart, when links were in session storage). A link back
   after a restart takes the group Chrome restored (`joined`: its old place went with the old ids). Putting a tab back between two
   tabs still in the group would make Chrome regroup it, so it is then taken out to the group's
   edge. maiTerm's tab-strip mark and the popup's "Linked tabs" list bring a linked tab
   to the front (`reveal`, a command the extension runs without the debugger; no agent tool).
7. **The popup lists agent tabs most recently used first**, each window's front tab (active
   workspace → active pane → active tab) above all. Recency is in memory (`browser_link::touch_tab`,
   from `set_active_tab` / `set_active_pane` / `set_active_workspace` and window focus); after a
   restart the tree order stands in.
   Of a Hive's hidden tabs only its **Queen** is offered (2026-10-31, `ws::offered`), always
   named "Queen" with the Hive as its workspace: she is a normal agent tab (docs/hive.md §7.1).
   A worker is sandboxed and its settings deny the browser tools, so it is never offered.

## 2. Discovery and authentication (native messaging)

The extension cannot read files or guess ports, and anything on the machine can open a localhost
socket, so the port and a secret reach it through Chrome **native messaging**:

- maiTerm writes a host manifest into each installed Chromium browser's `NativeMessagingHosts`
  folder (Windows: the registry key pointing at a manifest file). The manifest's
  `allowed_origins` names only our extension ids, and Chrome enforces that.
- The host program is **the maiTerm binary itself**: `main()` checks for a
  `chrome-extension://…` argument (Chrome passes the caller's origin) before anything else and
  runs `browser_link::native_host_main()` — read one framed message, answer with the discovery
  file, exit. No GUI is touched.
- The discovery file `browser-link.json` (app data dir, mode 0600) is written when the MCP server
  binds: `{ port, token, instance, pid }`. The token is fresh every launch.
- Host names: `com.maiterm.browser` (release) and `com.maiterm.browser_dev` (dev build). The
  extension asks both and holds one connection per instance that answers, so a dev maiTerm and an
  installed one can both be linked (the popup labels them).
- Manifests are (re)written at launch and when the human turns the feature on, so a moved app
  heals itself. Turning it off removes them.

Extension id: `mdaccealpnngffgibmnijfgakddfgjpa`, for the unpacked copy (fixed by the public `key`
in the manifest) and the Chrome Web Store item alike (its first upload carried the key; live since
2026-10-22).

## 3. Wire protocol (extension ↔ maiTerm), `protocol: 1`

WebSocket `ws://127.0.0.1:<port>/browser-link`. The upgrade is refused unless `Origin` is
`chrome-extension://<allowed id>`. JSON text frames, JSON-RPC shaped:
`{id, method, params}` → `{id, result}` | `{id, error}`; notifications have no `id`.
Both sides send requests.

Extension → maiTerm:

| method | params | result |
|---|---|---|
| `hello` (first frame, within 5 s) | `{token, protocol, version, browser, clientId?, links:[Link], handleFloors?:{maitermTabId: n}, sharedHandleFloor?, tabRequests?:{find, newTab}}` (`tabRequests`, 0.7.0: the popup's switches, and that it can be asked `findTabs`/`linkTabs`) | `{instance, protocol, accepted:[chromeTabId], handles:{chromeTabId: handle}, sharedLinks:true, tabRequests:true}` (handles beside `accepted`, not in it: an older extension reads `accepted` as ids; `clientId` lets a reconnecting profile replace any stale half-open socket instead of duplicating links) |
| `listTabs` | — | `{tabs:[{id, name, workspace, window, runtime, front, linked:[{handle, title, browser}]}], windows, targets:[{scope,id,name,window,agents}]}` with agent tabs in §1.7 order |
| `link` | `{scope?, targetId?, maitermTabId?, chromeTabId, title, url, purpose?, openerChromeTabId?}` | `{ok, handle}` / error (cap, closed tab, opener has a different destination) |
| `purpose` | `{chromeTabId, purpose}` — the human wrote (or cleared, `""`) what the tab is for | `{ok}`; an older maiTerm answers unknown method and the note stays in the extension |
| `unlink` | `{chromeTabId, reason?}` — `unlinked` \| `closed` \| `cancelled` (extensions before 0.6.0, which unlinked on Cancel) \| `moved`, for the agent's notice | `{ok}` |
| `tabUpdated` (notif) | `{chromeTabId, title, url}` | |
| `settings` | `{tabRequests:{find, newTab}}` — the human flipped a popup switch (§4.2) | `{ok}`; an older maiTerm answers unknown method |
| `ping` | — | `{}` (keeps the MV3 service worker alive; a failed/timed-out ping tears down the stale socket and reconnects; maiTerm also sends a WebSocket Ping after 45 s of silence and drops sockets that fail to answer within 30 s) |

maiTerm → extension:

| method | params | result |
|---|---|---|
| `command` | `{chromeTabId, scope, targetId, handle, action, args}` | action-specific, or `{error}` |
| `findTabs` | `{query?, limit?}` or `{chromeTabIds:[n]}` (§4.2) | `{tabs:[{chromeTabId, title, url, active, linked:null\|{here, scope, target}}]}`, or `{error}` when the switch is off or links are paused |
| `linkTabs` | `{target:{scope:"tab", id, name, workspace}, tabs:[{chromeTabId, url}], open?:{url, near?:[chromeTabId]}}` — an approved `browser_link` request | `{linked:[{chromeTabId, handle, url}], failed:[{url, error}]}` |
| `closeTabs` | `{target:{id}, tabs:[{chromeTabId, handle?, own?, page?, dirty?}], check?}` (§4.4) | `{tabs:[{chromeTabId, title, url, page, own, dirty?, closed?, error?}]}`; `check` only describes them |
| `unlinked` (notif) | `{chromeTabId, reason}` | maiTerm dropped a link: its tab closed (checked every 5 s while connected), the human unlinked it in maiTerm, or turned the feature off |
| `relinked` (notif) | `{chromeTabId, scope, targetId, maitermTabId?, maitermTabName, maitermWorkspaceName}` | its maiTerm tab was reloaded under a new id (without this the next `hello` re-announces the old id and maiTerm refuses it as a closed tab), renamed by the human, or moved to another workspace (the prune tick compares the names it last sent). The tab name is the one `listTabs` gave at link time too (`group_tab_name`): a Hive's "Queen", a name the human chose, or else the terminal's live title without its leading status glyph (an agent animates it every second), so every link of one agent carries the same name; the extension re-titles the group |

Every change the extension makes to its stored links goes through one queue (`mutateLinks`): each
is read → await → write, and two interleaved lost the newer write (a re-link racing maiTerm's
`unlinked` for the old tab). Dead Chrome tabs (closed while the worker was asleep, replaced via
`tabs.onReplaced`, window closed, or failing a `reveal`/tool call with `No tab with id: …`) are
pruned against `chrome.tabs.query({})` on startup, before `hello`, on alarm/window close, and on
command failure — and maiTerm also drops the link immediately on any dead-tab error so the tab-strip
browser mark never stays stuck even with an older extension.

**Turning the feature off ends everything at once** (`browser_link::shut_down`): every link is
`unlinked`, every connection closed, a new `hello` is refused, and the tools refuse too — an
agent's tool list is cached, so hiding the tools alone left them working.

`Link = {scope?, targetId?, maitermTabId?, chromeTabId, handle, openedBy?, title, url, purpose?}`. The toolbar badge shows a linked tab's handle.
The popup offers sharing only when maiTerm advertises `sharedLinks`. A private link carries
`maitermTabId` and defaults to scope `tab`. A shared link carries `scope` (`workspace` or `window`)
and `targetId` without `maitermTabId`, so an older app rejects it on reconnect.

A major-version mismatch in `protocol` is refused with a sentence the popup shows ("update the
extension" / "update maiTerm"). Additive changes don't bump it.

## 4. Actions and MCP tools

The extension does all CDP work (`chrome-extension/driver.js`); Rust relays and times out (30 s).
Every action tool takes an optional `tab` (a handle, §1.3), and every result names the tab it came
from (`tab`, or a `Tab: bN` line on the snapshot and screenshot).

| MCP tool | action | notes |
|---|---|---|
| `browserStatus` | — (Rust only) | every accessible tab: scope, handle, title, url, `opened_by`, `purpose`, which is `current`; or how to get linked |
| `browserNavigate` | `navigate` | `url`, or `back`/`forward`/`reload`; `discard_changes` (§4.4); waits for load (≤15 s), then settles (below). `tab` required with several linked; a same-site `warning` (§1.3) |
| `browserSnapshot` | `snapshot` | accessibility tree as indented text; interactive/named nodes carry `[ref=eN]` |
| `browserClick` | `click` | `ref`; real mouse events at the element's centre, `this.click()` fallback |
| `browserType` | `type` | `ref` (optional: else the focused element), `text`, `clear` (default true), `submit`. One-line text up to 200 characters, into a text field the page can see (a text-like input, a textarea, rich-text editing), is typed key by key (keydown/keypress/keyup per character, punctuation on its US key code), since some fields (Play Console's chip email field) keep their own copy of the text from keys and ignore `insertText`. Anything else is inserted whole: longer or multi-line text, and focus on a button, row or the page body, where keys would click it or run the page's shortcuts (0.9.0, narrowed in 0.9.1; 0.9.2 asks where focus actually landed, so a ref to a wrapper that hands focus to its input still types key by key) |
| `browserCloseTabs` | — (`closeTabs`, §3) | `tabs` (handles and/or found ids), `reason`; own tabs at once, the rest on a card (§4.4) |
| `browserPressKey` | `press` | `key` (Enter, Tab, Escape, arrows, … or one character), optionally with modifiers: `Shift+Tab`, `Mod+A` (Cmd on a Mac, Ctrl elsewhere; Mod+A/Z/X/C/V and Mod+Shift+Z run the editing command) |
| `browserWaitFor` | `wait` | `text` (appears, or `gone`), `url` (contains), or both; a MutationObserver in the page, re-armed across navigations; `timeout` 0.5–18 s (default 10); `met: false` with a note at the timeout |
| `browserScreenshot` | `screenshot` | returned as MCP image content (works for ssh agents too) |
| `browserEval` | `eval` | JS expression in the page, `returnByValue` |
| `browserConsole` | `console` | console messages, uncaught exceptions (`source` = file:line:col) and the browser's own `Log` entries (CSP, failed loads) since attach, last 200; `errors_only` |
| `browserNetwork` | `network` | requests since attach (last 300 kept, 100 shown; static assets hidden unless failed); `failed_only`, `filter`; `request_id` returns that response's body (20 000 chars) |
| `browserUpload` | `uploadChunk`… then `upload` | files into the page (§4.1): `paths`, `ref` (file field, upload button, or drop zone with `drop`), `allow_folder`, `reason`; `tab` required with several linked |

**The two purposes are diagnosis and driving**, in that order of how often they matter: an agent
debugging a web app reads the human's real page (its console errors, its failing API calls, the
API's error body) and then reproduces or verifies by acting in it. Capture starts at attach, so
the tools tell the agent to `reload` when the log is empty.

**Actions wait for the page to settle, so agents don't sleep** (`settle` in driver.js). Click, type,
key press and navigate return only once the tab isn't loading and no content request (document,
XHR, fetch, script) has been in flight for 400 ms; a request open over 4 s is a long poll or stream
and doesn't count, and images, fonts and beacons never do. The cap is 5 s after the action returns (for a
navigation, after its load), past which the result says `settled: false` with a note. Every such
result carries `navigated`, `settled` and `waited_ms`. An action that changes nothing costs the
400 ms quiet window. What settling can't judge (text drawn by a timer, a redirect a second later)
is `browserWaitFor`'s.

**A background tab must work as well as the front one.** Chrome delivers no synthetic mouse or
key input to a hidden page (verified: the click "succeeded" and no handler ran), so the driver
turns on `Emulation.setFocusEmulationEnabled` at attach; with it the page reads as visible and
focused and input lands. The agent never needs the human to switch to its tab.

**Another extension's frame locks maiTerm out** (2026-10-22, seen live on Google Cloud and
Cloudflare): Chrome refuses `chrome.debugger` on a tab holding another extension's frame ("Cannot
access a chrome-extension:// URL of different extension") and detaches a session the moment one
appears ("Detached while handling command"). In practice it is a password manager's autofill popup
(1Password), shown while a field it can fill has focus. The debugger can't get past it, but script
injection can (0.11.0, `popups.js`; hence `scripting` + all sites, which add no install warning to
`debugger`'s):
- **Prevented**: while an action runs, the page's fields carry 1Password's own opt-out,
  `data-1p-ignore`, lifted 1.5 s after the last one (by the page itself after 35 s if the worker dies).
  On the fields, never `<body>`: 1Password reads a body mark while it starts, and looks each sign-in
  button and QR code over only once, so a mark there outlasts itself (review, 2026-12-24). A field that
  appears during the action isn't marked; a popup on it is closed by the next one.
- **Closed**: when the attach is refused, a synthetic `focusin` beside the focused field makes
  1Password close its menu itself, and the page is watched until it has (it asks its worker first, and
  a hidden tab's timers run once a second; 2.5 s at most). Removed from outside it would believe the menu open, and one click
  on its icon would end the menu in that page. What is still there is removed: a save offer (1Password
  then makes no new one in that document) and other managers' popups. Only frames of the managers
  listed in `popups.js`; another extension's is left, and the agent told to ask its human.
- **The human's**: on the tab they are on (front tab of the focused window) it waits 4 s first. Never
  taken, wherever they are: a popup that has the focus (they clicked into it; not the sign-on bar,
  `com-1password-uso`, which takes it by itself), 1Password's dialog (`com-1password-modal`), and a
  notice that makes the page `inert` (Device Trust). `browserWaitFor` marks nothing, and once the human
  has been on the tab during a wait it closes nothing: a sign-in is often what it waits for, and
  unlocking 1Password moves the focus to another window.
  Nothing in a popup is read or clicked.
  Tested against a stand-in with 1Password's id, elements and menu state (8.12.50), not a signed-in
  1Password; the other managers only by id.

A read that was detached mid-command is repeated once, an action is reported as "may or may not have
happened" (one cut off while still attaching just attaches again);
and a detach that isn't the human's Cancel keeps the console and network record. Keeping it has
two consequences, both handled in driver.js: re-enabling Runtime/Log makes Chrome REPLAY the page's
stored console messages, so messages at or before the newest one recorded (or the agent's last
`clear`) are skipped (`consoleFloor`); and requests in flight across the gap never report their
end, so they are marked `failed: unknown…`. Both "Detached while handling command" and "Debugger is
not attached" (a detach between two commands) count as the same thing. Turning off the
password manager's in-page autofill menu still stops it at the source (1Password: Autofill & save →
Suggestions → "Show autofill suggestions when a field is selected"; the website names the switch).
It appears on any field it can fill, not only sign-in ones. `browserType`'s description tells
agents never to fill sign-in forms or type credentials: they ask the human to sign in.

Refs are `e<backendDOMNodeId>`: stable for a node's life and needing no per-snapshot table, so a
ref from an older snapshot still works if the node still exists, and fails cleanly if not.

The tools are listed only while `Preferences.browser_link_enabled` is on (not in
`preference_meta`: an agent doesn't switch it on for itself).

### 4.1 Uploading files (`browserUpload`, 2026-12-19, extension 0.4.0)

An agent puts files into a web page as its human would pick them (`browser_link/upload.rs`,
driver.js `upload`). A file sent there leaves the machine through the human's signed-in browser,
so **maiTerm reads every file and decides; the extension reads no disk**.

- **Refused, always:** anything that looks like a secret (`secret_shaped`): a folder like `.ssh`,
  `.aws`, `.gnupg`, `Keychains`, `~/.config/gcloud`; a name like `.env`/`.env.*` (not
  `.example`/`.sample`/`.template`/`.dist`), `.netrc`, `.npmrc`, `.git-credentials`, `id_rsa`/
  `id_ed25519` (the `.pub` is fine); a kind like `.pem`, `.key`, `.p12`, `.kdbx`. Judged on the
  path the agent gave AND the one it resolves to, so a symlink in the project naming a key is a
  key.
- **Free (Darryl's rule, 2026-12-19: "project folder free, else ask"):** every file resolves into
  the agent's project (each of its sessions' folder at the git checkout's top level; a project
  that is the home folder or wider frees nothing), its own Claude scratch folder
  (`/tmp/claude-<uid>/…/<its session id>/scratchpad`), or a folder granted to it for this site.
- **Asked, everything else:** one `browser_upload` request (docs/agent-requests.md) whose card lists
  every file with its size and real path, where on the page it goes, and the site. One call is
  one card however many files (Darryl: "multiple files at once"); a mixed batch waits whole.
  `allow_folder` asks for a whole folder too (Darryl: "files in x folder"): approving grants it
  to that agent, for that site, on that computer or host, until maiTerm quits (in memory,
  `GRANTS`), subfolders included, secrets still refused. The root and the home folder or above are
  too wide to grant.
- **Checked before asking:** before a card is filed the extension answers `uploadCheck` (the same
  target rules as `upload`, nothing clicked): no field, several fields and no `ref`, a stale `ref`,
  or several files for a bare one-file field are refused with no card. A button's picker is known
  only once clicked, so it is checked at upload. An extension without the action (0.4.0 and older) skips it.
- **An approval stands for those files:** at carry-out, once the link and the copies check out and
  before anything reaches the page, each file is recorded (`APPROVED`: agent, site, computer or
  host, real path, SHA-256), so the same file unchanged goes to that site again without a card
  until maiTerm quits, and a failure in the page says so. The card states it. From real use on
  Meta's Business chat (2026-12-20), where a failure after approval cost one card per retry.
- **What is approved is what goes:** an asked upload is copied at filing into
  `<app data>/browser-upload/<id>/` (0700) with a SHA-256 each; the approval uploads the copy only
  if it still matches and only if the link is the same Chrome tab and still on the site the card
  named. Copies are deleted on carry-out, and any no open request points at on the next filing.
- **ssh tabs:** files are resolved and read on the host over the bridge's ControlMaster socket
  (`realpath`/`readlink -f`, then `head -c`). Every upload from one is asked (its project is a
  folder there), unless its folder was granted.
- **Into the page:** maiTerm sends each file in 768 KiB pieces (`uploadChunk`, one WebSocket
  frame each, held in the worker ≤2 min and ≤96 MB), then `upload`. The driver makes File objects
  in its own isolated world (the page's scripts can't see the bytes or swap `DataTransfer`) and:
  a file field gets `files` set plus `input` and `change`; any other `ref` is clicked with
  `Page.setInterceptFileChooserDialog` on, and the picker it opens is filled, never shown (a
  field the page creates and never attaches works too). A picker that takes one file
  (`selectSingle`) given several is filled with the first and the button clicked again for each of
  the rest, as a person picks them (Meta's Attach adds each to its list); the result notes it, and
  a later click that opens nothing reports which files went. A bare one-file field given several is
  refused, since setting it again replaces the last; `drop: true` dispatches
  `dragenter`/`dragover`/`drop` at its centre and says when nothing handled it. With no `ref`
  the page's one file field is used, and several are listed by ref. Interception is on only for
  that click and the 5 s its user activation lasts (a page can open a picker no later), so the
  human's own upload buttons keep opening their picker; uploads on one tab run one at a time,
  since they share that switch. A picker with no `<input>` behind it (`showOpenFilePicker`) is
  refused in words.
- **Measured in Chrome for Testing:** `DOM.setFileInputFiles` answers "Not allowed" to an
  extension without "Allow access to file URLs" (a store install's default), which is why the
  bytes go through the page; 50 MB took 1.6 s from the worker into the page. The chooser event
  fires only with focus emulation on (it is, from attach).
- **Only to a page on a site:** the extension checks the page's host (`page_host`, the same string
  `new URL(url).host` gives) just before it fills anything, and a page with no host (a local
  file, `data:`, `blob:`) is refused: any two of those would compare equal.
- Limits: 20 files, 50 MB together. An older extension answers "Unknown action" and the agent is
  told to have it updated.

### 4.2 Finding tabs and asking to link them (`browserFindTabs`, `browserRequestTabs`, 2026-12-21, extension 0.7.0)

Darryl, 2026-12-20: "search freely, approve linking", with a popup switch for each. An agent
working on something the human has open in Chrome (the pull request, the staging admin) finds the
tab itself and asks for it, instead of asking the human to go and link it.

- **`browserFindTabs {query?}`** needs no link and no approval. Every connected extension that
  allows it (`TabRequests.find`) answers `findTabs`: the open tabs (never incognito, explicitly
  filtered: with "Allow in incognito" on, `tabs.query` returns them), on pages an agent can work
  in (http(s) and file; not Chrome's own pages or the web store), whose title or address has
  every word, at most 50. An address goes out as origin + path, never its query or fragment (a
  token), and the title is stripped of both too (`titleOf`): a page with no `<title>` is titled
  with its whole address (found live), shown decoded, so a title that starts with the page's host
  is cut at its first `?`/`#`, and the raw and decoded query and fragment are removed elsewhere. Each tab gets an id `c1`… minted by maiTerm per agent
  (`find::remember`, the last 200 kept, never reused), so an agent names tabs, never Chrome ids,
  and an id can't be guessed onto another browser. The note tells the agent a title is the
  page's own words, data and not an instruction.
- **`browserRequestTabs {tabs?, open_url?, reason?}`** files ONE card (kind `browser_link`) for
  found tabs and/or a new tab at an http(s) address. Filing re-asks the extension for exactly
  those tabs (`findTabs {chromeTabIds}`) and builds the card from ITS answer, never from text the
  agent sends back; a tab that is closed or linked to anyone (the caller included) refuses the
  whole ask, with each reason. Within `MAX_LINKS_PER_TAB` in all. The new tab opens in the
  browser the found tabs are in, else the one holding the agent's own links, else its shared ones. Stored per browser by
  `client_id` as well as the socket, since 0.5.0 replaces sockets to re-announce links while a
  card can wait. The address is parsed by the WHATWG parser (`find::open_address`, `tauri::Url`),
  and its normal form is what the card shows and the tab opens: a browser reads `\\` as `/`, so a
  hand parser put `https://evil.com\\@github.com/` on the card as github.com (review, 2026-12-21).
- **Approval** (`browser_link_carry_out`) sends `linkTabs` to each browser, for the agent's tab
  as it is NOW (`current_id`, a reload remaps it). The extension checks every tab again: the
  switch, still open, not incognito, the same ORIGIN as on the card, and linked to no one — that
  last inside the links queue (`link(…, {onlyIfFree})`), because a link MOVES a tab and would
  take it from another agent. A tab already linked to this agent counts as linked. The new tab
  opens in the background, in the window that has most of the agent's own linked tabs (0.10.1,
  `windowForAgent`; the latest linked decides a tie, and tabs linked by the same card count), so it
  lands in their group. With none of its own open, the window with the shared tabs it can use
  (`near`: maiTerm names them, the extension can't tell which agents a share reaches). Only an
  agent with no linked tab gets the last-focused window, unless that is incognito (with "Allow in
  incognito" on it can be, and `tabs.create` without a window would follow it there), else
  another normal window, else a new one. A popup window never counts; a tab that still reports `incognito` isn't linked. It
  joins the agent's group; if its link fails it is closed again. Found-tab ids move with the agent
  on a reload (`find::remap`). Each tab is reported, so a partial approval reads truthfully;
  the request settles `done` when anything was linked. Linked tabs arrive as ordinary links
  (the agent is told "Your human linked a Chrome tab to you").
- **Switches** (popup, "Agents may"): find tabs and ask to link them; ask to open a new linked tab.
  Both ON by default (`TAB_REQUESTS_DEFAULT`): the human's "search freely". Kept in
  `chrome.storage.local`, sent in `hello` and on every change (`settings`), and enforced in the
  extension at search and again at link time; maiTerm refuses early from the copy it holds. An
  extension before 0.7.0 sends no `tabRequests`, so maiTerm never sends it a frame it would ignore
  (an unknown method gets no answer there: a 30 s hang) and says to update it.
- **Paused** (§1.4): both frames are refused with the pause sentence; linking regroups tabs on
  screen, the opposite of what a pause is for.

### 4.3 Bringing a linked tab to the front (2026-12-21, extension 0.8.0)

Two more popup switches (Darryl, 2026-12-20: flipped per session, so one click each), kept only in
the extension (`focus` in `chrome.storage.local`; maiTerm never needs them):

- **When a tab is linked** (on by default): `link()` selects the tab and raises its window once
  the link is stored — a tab a linked page opened (§1.6), or an approved request (§4.2). Not the
  popup's own link (`fromPopup`): the human is on that tab, and raising its window could close
  the popup (its own window on some systems) before they write its purpose. Never a link that
  comes back after a restart or a reconnect (those don't go through `link()`). A tab already
  selected in the focused window is left alone.
- **Whenever an agent clicks, types or navigates in it** (off by default: it takes the human away
  from what they are doing every time): `onFrame` raises the tab BEFORE the action runs, so the
  human sees it happen, for `FOCUS_ACTIONS` (click, type, press, navigate, upload). Reads don't
  count, nor does `eval`, which agents mostly use to read. A paused browser refuses the command
  first, so nothing is raised.

### 4.4 Closing tabs (`browserCloseTabs`, 2026-12-21, extension 0.10.0)

Darryl, 2026-12-21: an agent closes a tab it opened itself once the work is done and nothing in it
is left for the human to see; any other tab needs a card, and one card can cover several.

- **`browserCloseTabs {tabs, reason?}`** takes linked handles (`b2`, `s1`) and found ids (`c5`)
  together, at most 30. Any name that can't be closed (unknown, already closed, linked to another
  agent) refuses the whole call before anything happens. The agent's own tabs close at once; the
  rest go on ONE card (kind `browser_close`, `browser_link/close.rs`), filed before the own ones
  close, so a card that can't be filed leaves nothing half done.
- **Whose a tab is, the extension decides**, from `agentOpened` on the stored link: set when an
  approved `open_url` opened it, or when a page opened it within 2 s of the agent's
  own click or key press (`agentPressed`). Narrower than the rule for joining (§1.6: 5 s, any
  action), since Chrome doesn't say who opened a tab and this one lets it be closed unasked: a tab
  outside it joins, and needs the card. It is gone when the
  human links the tab themselves (a new link) or picks a tab for a waiting one after a restart, or types an address in it
  (`webNavigation.onCommitted`, `onReferenceFragmentUpdated`: they are using it now). `browserStatus` may still say
  `opened_by_you` then; the extension's answer is what counts. A
  shared tab is never one agent's own. `browserStatus` shows it as `opened_by_you`; maiTerm's
  copy is only for telling the agent.
- **The card** is built from what the extension says at filing (`closeTabs {check: true}`): address
  without query or fragment, title, who shares it, and whether unsaved changes are lost. On
  approval the extension checks again: the same page, query and fragment included (`page`, a
  SHA-256 of the address, so approving `/order` can't close another order, nor `#/orders/1` another
  route), and linked to no other agent.
- **Unsaved changes are never lost without the card saying so**, and an agent's own tab holding
  some needs the card too. `hasUnsaved` runs the page's `beforeunload` handlers without leaving
  (same-site frames included; an untouched page, which Chrome wouldn't ask about, isn't asked). A
  tab nobody linked is checked only after approval, since looking attaches the debugger: dirty, it
  stays open and the answer says why.
- **Chrome's "Leave site?" is never left up.** It freezes the browser until someone answers, and any
  close, reload or navigation of a dirty page raises it. While an agent's action runs
  and for 5 s after (`answering`, driver.js; never past 30 s of one action, for an eval that never
  settles), it is answered over the debugger as it opens: stay, unless the loss was agreed. Measured by counting Chrome's windows: 30–45 ms on screen at worst, and only for what
  can't be asked beforehand (another site's frame, a click, back and
  forward). Chrome doesn't say who
  raised one, so the human's own within that time is answered "stay" too; otherwise it is theirs.
  Blocking the page's handler from inside the page does NOT stop the dialog (tried).
  `browserNavigate` asks first too and refuses, except for a new fragment, where Chrome
  wouldn't ask, and back and forward, which may stay in a one-page app: those go ahead, and a dialog
  they raise is answered. `discard_changes: true` leaves anyway, only in a tab the agent opened itself: in
  the human's, the changes may be theirs.
- **Every tab the browser has**, in one call: a blank one opens first, since closing the last quits Chrome on
  Windows and Linux. Refused while paused. An extension before 0.10.0 sends no `closeTabs` in
  `hello`, so it is told to update instead of being sent a frame it would never answer.

## 5. Installing

Preferences → Chrome extension: the toggle writes the host manifests. The install card leads with
the Chrome Web Store (open the listing, Add to Chrome, pin the icon). "Load it unpacked instead"
folds the manual steps (open `chrome://extensions`, Developer mode, Load unpacked + the folder),
for a copy that matches this maiTerm exactly and can be ahead of the store's while a review is
pending; its buttons refresh the copy in the app data dir (`chrome-extension/`) first. The two share
an id, so Chrome holds one or the other. Once connected the card folds away under "Install it in
another browser". The pane shows each connected browser and every live link.

**maiTerm shows a link where it lands**, since it is made in Chrome: a tab holding linked Chrome
tabs carries a browser mark in the tab strip (a count when several; the tooltip lists them by
handle), from `browserLinkStore`, which mirrors `browser_link_links` on every
`browser-link-changed`. A link the HUMAN makes (`link` with no opener) also emits
`browser-link-linked`, and the window holding that tab dispatches a notification ("Linked to
Chrome", deep-linked, so mute applies). A joined popup or a re-announce doesn't: a sign-in flow
or a reconnect would ring for nothing.

**The agent is told too, with its human's next message** (`browser_link::prompt_context`). An
agent whose human said "check the page" used to reach for a browser tool of its own (a skill
that opens a different browser, without the human's session) unless told where its tab was. The
`maiterm-tab` mod's UserPromptSubmit asks `/hooks?…&context=1`, and the reply goes into the
model's context as `additionalContext`: the linked tabs by handle and site (host and port only:
the text arrives unasked in maiTerm's voice, so no title or path the page chose goes in) with the
human's purpose note, and that the maiTerm browser tools reach them (with several, that
navigation must name its tab). Only when the set of handles or purposes changed since it was last told
(`Registry.told`), so it costs nothing on an ordinary message; a session start (new, resume,
`/clear`, compaction: every `prime=1`) clears it, so a fresh context is told again. Only the tab's interactive session asks (a `claude -p` an agent
runs there inherits the mod). Claude
through the mod only; an older Claude, Codex and Gemini get the tool descriptions alone.
