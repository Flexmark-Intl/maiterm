# Chrome Web Store submission

Copy-paste source for the developer dashboard. Keep it in sync with `manifest.json`,
`PRIVACY.md` and `docs/browser-link.md`: if they disagree, the listing is wrong. The store
points at two website pages: `website/src/content/docs/features/chrome-extension.md` and
`website/src/content/docs/chrome-extension/privacy.md`, which is `PRIVACY.md` with a title, so
change both together.

Upload artifact: `dist/maiterm-chrome-<version>.zip` (`scripts/package.sh`). The FIRST upload is
`scripts/package.sh --with-key ~/.config/maiterm/chrome-extension-key.pem`, so the store keeps
the extension id maiTerm already trusts. See [PUBLISHING.md](PUBLISHING.md).

None of this can be set through the API; it is entered by hand once.

---

## Store listing

**Name**

```
maiTerm
```

**Summary** (132 characters max)

```
Link a Chrome tab to a maiTerm agent, workspace or window so agents can inspect the page, diagnose errors and interact with it.
```

**Category:** Developer Tools
**Language:** English (United States)

**Detailed description**

```
maiTerm for Chrome connects a browser tab you choose to maiTerm, the terminal for working with coding agents (https://maiterm.dev). Link it to one agent or share it with a maiTerm workspace or window. Sharing gives current and future agents there access to the same page, signed in as you.

DIAGNOSE
- Console errors and warnings, with the file and line they came from
- Network requests: which failed, their status and timing, and the body an API returned
- The page as an accessibility tree: headings, text, links, buttons and form fields

DRIVE
- Click, type, press keys and navigate
- Screenshots
- Run JavaScript in the page

Typical uses: an agent fixing a bug reproduces it in your real, signed-in app and reads the failing request; an agent checks its change in the browser instead of asking you to; an agent walks a flow you would otherwise click through by hand.

YOU STAY IN CONTROL
- Only you link a tab: from this extension's icon, or by approving an agent's request in maiTerm. Agents may search the titles and addresses of your open tabs to ask for one (never incognito tabs); a switch in the popup turns that off.
- An agent can close a tab it opened itself. Any other tab closes only when you approve it in maiTerm, and unsaved changes are never lost without the request saying so.
- Each agent can use only the tabs linked to it. Popups a linked page opens for an agent inherit the same access.
- Chrome shows its "started debugging this browser" bar while a linked tab is in use. Chrome shows it in every tab, but only the tabs you linked are attached. Close it to pause every agent until you press Resume (your links are kept), use Disconnect all to end every link, or close a tab or click Unlink to end that one.
- It works in the background: you can keep using other tabs while an agent works in its own.

REQUIRES maiTerm
The extension does nothing on its own. It talks only to the maiTerm app on your own computer (127.0.0.1), which you turn on in maiTerm → Preferences → Chrome extension.

PRIVACY
No analytics, no telemetry, no servers of ours. What an agent reads from a linked tab goes to your local maiTerm and to that agent. Full policy: see the privacy link on this page.
```

**Privacy policy URL**

```
https://maiterm.dev/chrome-extension/privacy/
```

**Homepage URL:** `https://maiterm.dev/features/chrome-extension/`

---

## Privacy practices tab

**Single purpose**

```
Lets an AI agent running in the maiTerm desktop app diagnose and operate the browser tabs that the user has explicitly linked to that agent, its workspace or its window, including popups those tabs open.
```

**Permission justifications**

`debugger`

```
This is how the agent works in the tabs the user linked (and popup windows those tabs open), and only those. Through the DevTools Protocol it reads the page's accessibility tree, console errors and network requests (including a failing request's response body, which is how a developer finds why an API call broke), takes screenshots, sends clicks and key presses, and puts files the agent uploads into the page's file field (the file's contents come from the maiTerm app, which reads and authorizes it; the extension reads no files itself). Content scripts cannot do this: they cannot read network traffic or uncaught errors from other scripts, and their synthetic events are untrusted, so pages ignore them. The debugger is attached only to a tab the user linked, or, for the moment it takes to check for unsaved changes, to a tab the user has just approved closing in maiTerm; Chrome's "is debugging this browser" bar shows while it is attached, and closing it pauses the agents: the debugger stays detached until the user presses Resume in the popup.
```

`nativeMessaging`

```
Used once per connection to ask the maiTerm desktop app, through its registered native host, which local port it is listening on and for a per-launch secret. That is how the extension finds the app and proves to it that it is this extension. No other data passes this way.
```

`tabs`

```
The popup needs the current tab's id, title and address to link it, and the extension shows a badge on linked tabs and tells the app when a linked tab navigates or closes. Titles and addresses are only ever sent to the user's own maiTerm app on 127.0.0.1: for linked tabs, and, while the popup's switch allows it, the titles and addresses (without query or fragment) of open tabs matching an agent's search, so the agent can ask the user to link one. Incognito tabs are never included.
```

`tabGroups`

```
Puts linked tabs into groups named for the selected agent, workspace or window, so the user can see in their tab strip which tabs are linked (Chrome's debugging bar shows in every tab and can't say which). When the link ends, the tab is taken out of the group and put back where it was. Only linked tabs are grouped; tabs already in one of the user's own groups are left alone.
```

`webNavigation`

```
Tells the extension which tab opened a new tab or popup, so a sign-in popup opened by a linked page can inherit the same access, and a tab the user opens themselves from a linked page is kept out of that agent's tab group. Chrome's tab opener information names the wrong tab when a background tab opens one; navigation events name the right one. Nothing from these events leaves the user's computer.
```

`scripting`

```
Chrome refuses the debugger on a page while another extension's frame is in it, and a password manager's autofill popup is such a frame, so it stops the user's agent until the user dismisses it by hand. In a tab the user linked, while the agent works there, the extension runs a small packaged function that (1) sets the password manager's own documented opt-out attribute (data-1p-ignore) on the page's form fields for a few seconds so the popup does not open, and (2) closes such a popup if one is already in the way, but never a menu or save offer the user has clicked into. It reads nothing from the page or the popup, clicks nothing in it, and runs no remote code.
```

Host permission (`<all_urls>`)

```
Needed only for the scripting use above: the user can link any website's tab to their agent, so the site isn't known in advance. Scripts run only in tabs the user has linked, or approved closing. No page content is read this way.
```

`storage`

```
Keeps the user's links (tab ids, titles, addresses, purpose notes and the agent tab, workspace or window each is linked to) in local storage, so a link survives a browser restart or an extension update; it is removed when the link ends. Local storage also keeps the popup's switches, a random profile id for reconnects and the names of the tab groups the extension made (the last 100), so it can ungroup ones a browser restart left behind without touching the user's own groups.
```

`alarms`

```
Retries the connection to the maiTerm app every 30 seconds, so the extension reconnects when the user starts maiTerm or the background worker restarts.
```

**Remote code:** No, I am not using remote code. (JavaScript the agent runs with its eval tool is
sent to the page through the DevTools Protocol, not executed in the extension.)

**Data usage** — tick:

- Website content (text, the page structure, network responses of a linked tab)
- Web history (titles and addresses of linked tabs)

Certify: not sold to third parties; not used for purposes unrelated to the single purpose; not
used for creditworthiness or lending.

---

## Graphics

Built by `node chrome-extension/scripts/store-assets.mjs` into `store-assets/` (1280×800): the
REAL popup in Chrome for Testing, talking to a stand-in maiTerm with a staged cast, so no real tab
names, hosts or paths reach a shot. Re-run it after any popup change.

- Store icon 128×128: `store-assets/store-icon-128.png` (96px artwork, 16px transparent padding)
- Screenshot 1: `store-assets/screenshot-1-link.png` — picking the agent
- Screenshot 2: `store-assets/screenshot-2-linked.png` — linked, beside a page with a failing request
- Small promo tile 440×280: `store-assets/promo-small-440x280.png`
- Marquee promo tile 1400×560: `store-assets/promo-marquee-1400x560.png`

The icon and tiles come from `python3 chrome-extension/scripts/store-brand.py`, drawn from the app
icon and `scripts/make-brand.py`'s wordmark, so a rebrand re-runs into them.
