---
title: Privacy Policy — maiTerm for Chrome
description: What the maiTerm Chrome extension reads, where it goes, and what it keeps.
---

Last updated: 24 December 2026

## The short version

The extension sends nothing to Flexmark, to us, or to any server of ours. It talks to one
place only: the maiTerm app running on your own computer (`127.0.0.1`). It has no analytics, no
telemetry and no account.

What it reads from a tab you linked goes to that maiTerm app, and from there to each authorized AI agent
that requests it. Each agent may send it on to its AI provider, for example Anthropic or
OpenAI, as part of its conversation. That provider's policy governs what happens to it there.

## Which tabs it touches

Only tabs you link yourself, and the tabs those pages open for the agent:

- **You choose who has access** in the popup. The default is one maiTerm agent tab.
  Choosing a workspace or window lets all eligible agents there use the same signed-in
  page, including agents that join later. They can also read the purpose note and any
  console and network history still held for that link. An agent loses shared access
  when it leaves. Closing the workspace or window ends its links.
- **Popups inherit access.** This includes a sign-in window a linked page opens and tabs
  it opens within a few seconds of an agent acting on it.

An agent cannot create a link or change the audience you selected.

The extension uses Chrome's debugger (the DevTools Protocol) on linked tabs only. While it does,
Chrome shows its "started debugging this browser" bar, in every tab of every window: the bar is
about the whole browser, and doesn't mean the extension can reach the other tabs. Closing that
bar pauses every link: the extension lets go of the tabs, and agents can do nothing in them until
you press **Resume** in its popup. Closing a tab, clicking **Unlink**, or turning the feature off
in maiTerm ends that tab's link (or all of them, for the last), and **Disconnect all** in the
popup ends every link at once.

Chrome doesn't let the debugger into a page while a password manager's popup is in it. So while an
agent works in a linked tab, the extension asks 1Password not to open its popup on that page's fields
(with 1Password's own opt-out mark, lifted seconds later), and closes a password manager's popup that
is in the way, unless it is a menu or save offer you have clicked into. The same goes for a tab you approved an agent's request
to close. It does not read the popup or click in it. That is all
the "scripting" permission and the access to all sites are used for.

It does read the title and address of your open tabs, and which tab opened which, because it
needs them to mark linked tabs, to tell maiTerm which page a link is on, and to know when a linked
page opened a new tab. Those never leave your computer except as
part of a linked tab's information sent to your local maiTerm.

An agent in maiTerm can also search your open tabs, to ask you to link one: the extension sends
your local maiTerm, for that agent, the title and address of each open tab that matches its
search, at most 50, with the address's query and fragment (where tokens live) removed from both.
Incognito tabs are never searched. Nothing is linked until you approve the agent's request in
maiTerm. The switch "Find my tabs and ask to link them" in the extension's popup turns searching
off, and "Ask to open a new linked tab" stops agents asking for a new tab.

An agent can close a tab it opened itself. Any other tab closes only when you approve it in
maiTerm; a tab you hadn't linked is then checked for unsaved changes as it closes, and stays open
if it has any.

## What it reads from a linked tab

An authorized agent can request any of the following.

- the page's accessibility tree: its headings, text, links, buttons and form fields, with their
  values;
- console messages and errors, and the browser's own warnings;
- network requests (addresses, methods, status codes, timings) and, when asked for one request,
  that response's body;
- a screenshot;
- the result of JavaScript the agent runs in the page.

It can also click, type, press keys and navigate in that tab, in your logged-in session.

It can upload files into that tab's page, the way you would pick them yourself. The extension
never reads your disk: maiTerm reads each file and decides whether it may go, then hands its
contents to the extension, which gives them to the page. Files in the agent's own project or
scratch folder go at once. Any other file waits for you to approve it in maiTerm. Files that
look like secrets, such as keys and `.env` files, are always refused. A file in transit is held in
memory only until it is given to the page, and for two minutes at most.

## What it stores

In `chrome.storage.local`, on this computer only, until the link ends:

- each linked Chrome tab's id, title, address, optional purpose note, handle, opener
  and original position, along with the type, id and name of its maiTerm destination
  and the workspace name for an individual agent. They are kept through a browser restart
  so the link can return to the tab Chrome restores at the same address. A link whose tab
  doesn't come back is forgotten 10 minutes after the restart.
- the highest private handle per agent and highest shared handle per app (for the last 200
  agents), so a closed tab's handle stays retired.

In `chrome.storage.session`, which Chrome clears when the browser closes, only a marker that
tells a browser restart from the extension's own restart.

Console and network logs are kept in memory only while a tab is linked (the last 200 console
messages and 300 requests), and are discarded when the link ends.

In `chrome.storage.local`, the extension keeps a random browser profile id to recognize
reconnections, the ids (numbers only) of up to 50 recently open tabs to tell a browser restart
from an extension update, when you paused the links (until you resume), the popup's switches,
and the last 100 group titles it assigned. These titles can include agent,
workspace and window names. It uses them to remove leftover groups after a restart.
It uses no synced storage.

## How it finds maiTerm

Through Chrome native messaging: Chrome runs maiTerm's own program, which answers with the port
maiTerm is listening on and a secret that changes each time maiTerm starts. The extension then
connects to `ws://127.0.0.1:<port>`. maiTerm refuses any other extension and any wrong secret.

## Contact

Questions: open an issue at https://github.com/Flexmark-Intl/maiterm/issues
