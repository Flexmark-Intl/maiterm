---
title: Chrome Extension
description: Link tabs in your own Chrome to a maiTerm agent, and it can diagnose and drive them — console errors, failing requests and their responses, the page itself, clicks and typing — signed in as you.
---

An agent fixing a bug in a web app usually can't see the bug. It reads the code, guesses, and asks you to reload the page and tell it what happened. Tools that give an agent a browser give it a *new* one: no logins, none of your data, often not the state the bug needs.

The **maiTerm extension for Chrome** lets an agent work in **your** browser instead, in the tabs you choose. Choose a maiTerm agent tab, workspace or window. Agents with access can do the following.

**Diagnose it**

- read the console: errors and warnings, uncaught exceptions with the file and line they came from, and the browser's own warnings (a blocked script, a failed load);
- read the network: which requests failed, their status and timing, and the body an API returned, which is usually where a broken call says why;
- read the page as an accessibility tree: headings, text, links, buttons and form fields with their values.

**Drive it**

- click, type, press keys, and go to an address, back, forward or reload;
- take a screenshot;
- run JavaScript in the page.

All of it in your real, signed-in session, and in the background: the tab doesn't have to be the one you're looking at, so you can keep working in another while the agent works in its own.

<figure>
  <img src="/screenshots/chrome-linked.webp" alt="A web app showing a failed request, with the maiTerm extension's popup open beside it: linked to the agent tab web-ui" />
  <figcaption>A linked tab. The agent reads the failing request and works the page.</figcaption>
</figure>

## You stay in control

- **Only you link a tab**, from the extension's icon in the browser. No agent can link one, pick one, or see your other tabs.
- **You choose who has access.** A link can belong to one agent, a workspace or a window. A [popup](#several-tabs-and-popups) the page opens for an agent inherits that choice.
- **Chrome shows that it's happening.** While a linked tab is in use, Chrome shows its "started debugging this browser" bar. Chrome shows it in **every** tab of every window, because it's about the whole browser, but only the tabs you linked are attached; the rest stay out of the agent's reach. Closing that bar **pauses** every link: agents can do nothing in your tabs until you press **Resume** in the extension's popup, and your links are kept, which is handy before you share your screen. **Disconnect all** in the popup ends every link at once. To end one, close the tab, click **Unlink**, or turn the feature off in maiTerm.
- **Nothing leaves your computer through the extension.** It talks only to maiTerm on your own machine. What the agent reads from the tab goes to that agent, as everything else it reads does. See the [privacy policy](/chrome-extension/privacy/).

## Setting it up

The extension needs the maiTerm app; on its own it does nothing.

Install it from the [Chrome Web Store](https://chromewebstore.google.com/detail/maiterm/mdaccealpnngffgibmnijfgakddfgjpa). It needs maiTerm 3.11.0 or later.

1. In maiTerm, open **Preferences → Chrome extension** and turn on **Let agents diagnose and drive linked browser tabs**. This gives agents the browser tools and lets the extension find maiTerm.
2. Add the extension, once per browser: **Add from the Chrome Web Store** in that section opens its store page, where you click **Add to Chrome**.
3. Click the puzzle-piece icon in Chrome's toolbar and pin **maiTerm**. That icon is where you link a tab.

The store updates the extension on its own. If you loaded it unpacked before it was in the store, remove that copy on `chrome://extensions` first: they share an id, and Chrome keeps only one.

<details>
<summary>Loading it unpacked instead</summary>

maiTerm also keeps a copy of the extension on disk that matches the app exactly, which can be newer than the store's while a store review is pending. Under **Preferences → Chrome extension → Load it unpacked instead**:

1. Click **Open in Chrome** to open Chrome's extensions page (`chrome://extensions`).
2. Turn on **Developer mode**, the switch at the top right.
3. Click **Load unpacked** and choose the folder maiTerm shows. **Copy path** and **Show in Finder** are beside it. The folder is inside your hidden Library: in Chrome's file picker, press ⌘⇧G, paste the path and press Return.

That copy updates with maiTerm, not the store.

</details>

It works in Chrome and other Chromium browsers: Brave, Edge, Vivaldi, and Arc on macOS. Within 30 seconds the browser appears under **Connected browsers**.

## Linking a tab

<figure>
  <img src="/screenshots/chrome-link.webp" alt="The maiTerm extension's popup listing agent tabs to link the current page to" />
  <figcaption>Choosing the agent tab that may use this page.</figcaption>
</figure>

1. Open the page in your browser.
2. Click the maiTerm icon in the toolbar. Choose **Agent tab** (the default), **Workspace** or **Window**. These last two choices need extension 0.3.0 and maiTerm 3.26.0 or later.
3. Filter the list and click a destination. **Agent tab** lists the front tab of each window first. **Workspace** and **Window** show how many eligible agents are there now.

Sharing gives every eligible agent in that maiTerm workspace or window access to **the same signed-in page**, including its purpose note, console and network history. New agents gain access when they join. Agents that leave lose access. A workspace link follows the workspace if you move it to another window. Closing the last agent leaves the shared link in place until you unlink it or close its workspace or window.

Chrome groups private tabs under names like **api/nova-agent** and shared tabs under names like **Workspace · api** or **Window · Work**. The toolbar badge shows the handle all agents use for the page. In maiTerm, each eligible tab gets a browser icon. Hover to see its pages or click to show one in Chrome. Use **Unlink for everyone** to end a shared link.

When a link ends, however it ends, the tab leaves the group and goes back where it was. A tab already in a tab group of your own stays in your group, and one you've dragged somewhere else since stays where you put it. The extension's menu lists every linked tab, from whatever page you open it on, with a click to go to each.

Tell the agent what to look at: "the orders page won't load, find out why" is enough for it to read the failing request and its response. To end it, click the icon again and **Unlink**, or click **Unlink** beside it in **Preferences → Chrome extension → Linked tabs**, which lists every link.

A link follows the tab: navigating, or reloading the page, keeps it. Reloading the *agent's* tab in maiTerm keeps it too. Links don't outlive the browser: after a restart of Chrome, link the tab again.

### Several tabs and popups

Each agent tab, workspace and window can have up to eight links of its own. For example, you can link an app and its admin panel, two users in a chat app, a page and the docs it's built from. Link each one as above. Private handles start with **b** and shared ones with **s**. Each agent selects its own current tab. If two agents try to use a shared tab at once, one gets a busy message. Linking another tab leaves each agent’s current selection in place.

A tab a linked page opens inherits the same audience, so a flow like "Sign in with Google" can finish in its popup. That happens when the page opens a popup window, or opens a tab as the agent clicks, types or presses a key in it. A tab you open yourself from a linked page, with a middle-click say, stays yours, even while the agent is reading that page. The agent is told on its next step when a tab joins, closes, or is unlinked or moved to another agent.

To change who has access, unlink the tab and choose a new destination.

A Claude Code agent is told which tabs you've linked with your next message to it: each tab's name, its site and what you said it's for, and again whenever that changes. So "check the page" can mean the tab you linked without you naming it. It's told when none is linked any more, too. Agents in other runtimes see their tabs through `browserStatus`.

When tabs have different jobs, say what each is for. Once a tab is linked, the extension's menu on that tab has a **What is this tab for?** box: "staging admin, signed in as support", say. The agent is told, and sees it beside the tab's name from then on. With two or more tabs linked, an agent has to name the tab it loads a page in, and if it loads a site that another of its tabs already has open, it's warned and told how to put the page back.

:::note
Several tabs per agent and popups joining need maiTerm 3.12.0 or later. Purpose notes need extension 0.2.3 and maiTerm 3.13.0. In 3.11.0 an agent has one tab, and linking another replaces it.
:::

## The tools

Agents in an agent tab get these while the feature is on. Every one acts on the caller's own linked tabs: the one it names with `tab` (**b1**, **s1**…), or the one it named last. An agent with no linked tab is told to ask you to link one.

| Tool | What it does |
|------|-------------|
| `browserStatus` | This agent's linked tabs, each with its scope, handle, title and address, what you said it's for, which one opened it, and which is current |
| `browserConsole` | Console messages, uncaught exceptions with their source, and the browser's warnings since the link — or only errors |
| `browserNetwork` | Requests since the link: method, address, status, failure, size and time; failed ones only, or one request's response body |
| `browserSnapshot` | The page as an accessibility tree, each element it can act on numbered for the tools below |
| `browserClick` | Click an element from the snapshot, with real mouse events |
| `browserType` | Type into an element, or the focused one |
| `browserPressKey` | Press a key or a combination: Enter, Tab, Escape, arrows, Shift+Tab, Cmd/Ctrl+A and so on |
| `browserWaitFor` | Wait until text appears or disappears, or the address changes, and return the moment it does |
| `browserNavigate` | Go to an address, or back, forward or reload, and wait for the page. With several tabs linked, the agent must say which |
| `browserScreenshot` | What the tab shows, as an image |
| `browserEval` | Run a JavaScript expression in the page and return its value |

Clicks, typing, key presses and navigation wait for the page to settle (a page load finished and its requests quiet, up to a few seconds), so an agent can take its next step straight away instead of guessing how long to sleep. Settling needs extension 0.2.2, and `browserWaitFor` maiTerm 3.13.0.

Console and network records start when the agent first uses the tab, so for a bug that happens on load, the agent reloads the page first. The extension keeps the last 200 console messages and 300 requests per linked tab, in memory, and drops them when the link ends.

## Worth knowing

- **The debugging bar stays while tabs are linked.** The extension stays attached so it records console errors and requests while you use the page yourself; that is what lets an agent read the errors from a bug you just reproduced. If the bar bothers you, Chrome hides it when started with `--silent-debugger-extension-api`, which hides it for every extension, so use it knowingly.

- **A password manager's popup can lock the agent out.** Password managers such as 1Password show their autofill menu inside the page as their own extension's frame when a field has focus (sign-in fields, but also address, card and contact fields on any form), and Chrome lets no extension work in a tab while another extension's frame is in it. The agent waits a few seconds for it to close, then asks you to dismiss it (Escape, or a click elsewhere on the page). Agents are told never to fill in sign-in forms or type credentials: they ask you to sign in yourself.

  To stop the menu appearing on fields, turn off the password manager's in-page suggestions and keep filling from its toolbar icon or keyboard shortcut. In 1Password: open the extension's **Settings → Autofill & save**, and under **Suggestions** turn off **Show autofill suggestions when a field is selected**. Leave **Offer to fill and save logins and other items in fields** on; turning it off also stops 1Password filling at all.
- **It acts as you.** Clicking "Delete" in a linked tab deletes, in your account. Link a tab you're happy for the agent to work in, and say what it may and may not do.
- **Agent tabs only.** The popup lists maiTerm tabs running an agent, not shells or stack services. In a [Hive](/features/hive/), it offers the Queen, labelled **Queen**, and never a sandboxed worker.
