---
title: Chrome Extension
description: Link tabs in your own Chrome to a maiTerm agent, and it can diagnose and drive them — console errors, failing requests and their responses, the page itself, clicks, typing and file uploads — signed in as you.
---

An agent fixing a bug in a web app usually can't see the bug. It reads the code, guesses, and asks you to reload the page and tell it what happened. Tools that give an agent a browser give it a *new* one: no logins, none of your data, often not the state the bug needs.

The **maiTerm extension for Chrome** lets an agent work in **your** browser instead, in the tabs you choose. Choose a maiTerm agent tab, workspace or window. Agents with access can do the following.

**Diagnose it**

- read the console: errors and warnings, uncaught exceptions with the file and line they came from, and the browser's own warnings (a blocked script, a failed load);
- read the network: which requests failed, their status and timing, and the body an API returned, which is usually where a broken call says why;
- read the page as an accessibility tree: headings, text, links, buttons and form fields with their values.

**Drive it**

- click, type, press keys, and go to an address, back, forward or reload;
- close the tabs it opened, and [ask to close others](#closing-tabs);
- [upload files](#uploading-files) into the page's file field, upload button or drop zone;
- take a screenshot;
- run JavaScript in the page.

All of it in your real, signed-in session, and in the background: the tab doesn't have to be the one you're looking at, so you can keep working in another while the agent works in its own.

<figure>
  <img src="/screenshots/chrome-linked.webp" alt="A web app showing a failed request, with the maiTerm extension's popup open beside it: linked to the agent tab web-ui" />
  <figcaption>A linked tab. The agent reads the failing request and works the page.</figcaption>
</figure>

## You stay in control

- **Only you link a tab**, from the extension's icon in the browser or by approving an agent's request. An agent can [search your open tabs and ask](#an-agent-can-find-the-tab-and-ask) for the ones it needs, but nothing is linked until you approve the card, and it can't search incognito windows at all.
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

When a link ends, however it ends, the tab leaves the group and goes back where it was. A tab already in a tab group of your own stays in your group, and one you've dragged somewhere else since stays where you put it. An agent has one group per window: move one of its tabs into a window that already has its group, and the tab joins it (extension 0.10.1). The extension's menu lists every linked tab, from whatever page you open it on, with a click to go to each.

Tell the agent what to look at: "the orders page won't load, find out why" is enough for it to read the failing request and its response. To end it, click the icon again and **Unlink**, or click **Unlink** beside it in **Preferences → Chrome extension → Linked tabs**, which lists every link.

A link follows the tab: navigating, or reloading the page, keeps it. Reloading the *agent's* tab in maiTerm keeps it too.

Links also survive a restart of Chrome and an update of the extension (extension 0.5.0 or later). Chrome gives every restored tab a new identity, so when the browser starts each link looks for the tab Chrome restored at exactly its address, with the tab group's name to tell two tabs at one address apart, and keeps its handle, so the agent carries on with the same **b1** or **s1**. A link that can't be matched waits in the popup under **Waiting for their tabs**: open the page and link it back there, or click **Forget**. One whose tab never comes back is forgotten 10 minutes after the restart.

### Bring the tab to the front

Under **Bring the tab to the front**, two switches in the popup (extension 0.8.0) decide whether a linked tab comes forward in its window:

- **When a tab is linked**: when you approve an agent's request for it, or a linked page opens one, such as a sign-in popup. On by default.
- **Whenever an agent clicks, types or navigates in it**: for a session where you want to watch the agent work. It takes you away from what you're doing each time, so it starts off. Reading the page never counts.

### Several tabs and popups

Each agent tab, workspace and window can have up to eight links of its own. For example, you can link an app and its admin panel, two users in a chat app, a page and the docs it's built from. Link each one as above. Private handles start with **b** and shared ones with **s**. Each agent selects its own current tab. If two agents try to use a shared tab at once, one gets a busy message. Linking another tab leaves each agent’s current selection in place.

A tab a linked page opens inherits the same audience, so a flow like "Sign in with Google" can finish in its popup. That happens when the page opens a popup window, or opens a tab as the agent clicks, types or presses a key in it. A tab you open yourself from a linked page, with a middle-click say, stays yours, even while the agent is reading that page. The agent is told on its next step when a tab joins, closes, or is unlinked or moved to another agent.

To change who has access, unlink the tab and choose a new destination.

A Claude Code agent is told which tabs you've linked with your next message to it: each tab's name, its site and what you said it's for, and again whenever that changes. So "check the page" can mean the tab you linked without you naming it. It's told when none is linked any more, too. Agents in other runtimes see their tabs through `browserStatus`.

When tabs have different jobs, say what each is for. Once a tab is linked, the extension's menu on that tab has a **What is this tab for?** box: "staging admin, signed in as support", say. The agent is told, and sees it beside the tab's name from then on. With two or more tabs linked, an agent has to name the tab it loads a page in, and if it loads a site that another of its tabs already has open, it's warned and told how to put the page back.

:::note
Several tabs per agent and popups joining need maiTerm 3.12.0 or later. Purpose notes need extension 0.2.3 and maiTerm 3.13.0. In 3.11.0 an agent has one tab, and linking another replaces it.
:::

## An agent can find the tab and ask

An agent working on something you already have open doesn't have to stop and ask you to go and link it. With `browserFindTabs` it searches the titles and addresses of your open tabs (never incognito windows) and gets back up to 50 matches, each address without its query or fragment, which is where tokens usually live. Searching links nothing.

With `browserRequestTabs` it then asks for the tabs it needs, or for a new tab opened at an address when none has the page, on one card in the [Loom's Decisions](/features/loom/#decisions) and on your phone through [maiLink](/features/mailink/): **Link these tabs?**, or **Open and link this tab?** for a new one. The card names each page by what the browser reports, with the agent's reason quoted. Approve it and the tabs are linked to that agent, like a link you made from the popup; a tab linked to another agent can't be asked for. A new tab opens in the background, in the window with the agent's other linked tabs and in their group.

Two switches under **Agents may** in the popup turn this off: **Find my tabs and ask to link them** stops searching, and **Ask to open a new linked tab** stops requests for new tabs. Both are on by default. Finding tabs needs extension 0.7.0 or later.

## Uploading files

`browserUpload` puts files into a linked page the way you would pick them yourself: into its file field, through the file picker an upload button opens (the picker is filled, never shown), or onto a drag-and-drop zone. A picker that takes one file at a time is opened again for each file.

- **Files in the agent's project, or its own scratch folder, go at once.**
- **Anything else asks you first**, on one card listing every file, its size, where it is and the site it's going to: **Upload these files?**. Where the files would go is checked before you're asked, so a card isn't wasted on an upload that would fail.
- **A folder, for one site.** An agent that needs to keep uploading from somewhere else can ask once for a folder: **Allow uploads from this folder?** lets it upload anything in that folder to that site until maiTerm quits. A file you approved can likewise go to the same site again, unchanged, without a new card.
- **Secrets are always refused**: keys, `.env` and credential files, anything in `~/.ssh`, judged by where a path really leads, so a link in the project pointing at a key is still a key.
- **After a failure part-way**, the agent is told which files went in and resends only the rest, so nothing is attached twice.

maiTerm reads the files, never the extension, and an approved file is uploaded from the copy taken when you were asked, so changing it afterwards can't change what goes. An agent in an SSH tab uploads from its host, and always asks. Up to 20 files and 50 MB at a time. Uploading needs extension 0.4.0 or later.

## Closing tabs

An agent that opens tabs can clean up after itself. With `browserCloseTabs`:

- **A tab it opened itself closes at once**: one you approved it opening, or one a page opened on its own click or key press. Type an address into that tab and it counts as yours from then on.
- **Any other tab asks you first**: one you linked, or one it only found among your open tabs. One card covers them all, **Close this tab?** or **Close these tabs?**, naming each page. A tab showing another page by the time you approve stays open, and one linked to another agent can't be closed at all.
- **Unsaved changes are never lost without the card saying so.** Even its own tab needs your approval if the page has some. An agent also can't navigate away from a page with unsaved changes, unless it opened that tab itself and says to discard them.

Chrome's "Leave site?" dialog freezes the whole browser until someone answers it, so when something an agent does raises one, the extension answers it straight away, by staying on the page unless losing the changes was agreed. Closing tabs needs extension 0.10.0 or later.

## The tools

Agents in an agent tab get these while the feature is on. Apart from finding, asking for and closing tabs, every one acts on the caller's own linked tabs: the one it names with `tab` (**b1**, **s1**…), or the one it named last. An agent with no linked tab is told to find the page among your open tabs and ask for it, or to ask you to link one.

| Tool | What it does |
|------|-------------|
| `browserStatus` | This agent's linked tabs, each with its scope, handle, title and address, what you said it's for, which one opened it, and which is current |
| `browserFindTabs` | Search your open tabs (never incognito) by words in their title or address: up to 50, each address without its query or fragment, and whether it's already linked. Links nothing |
| `browserRequestTabs` | Ask you to link tabs it found, and/or a new tab at an address, on one card you approve |
| `browserCloseTabs` | Close tabs: ones it opened at once, any other, or one with unsaved changes, on one card you approve — [above](#closing-tabs) |
| `browserConsole` | Console messages, uncaught exceptions with their source, and the browser's warnings since the link — or only errors |
| `browserNetwork` | Requests since the link: method, address, status, failure, size and time; failed ones only, or one request's response body |
| `browserSnapshot` | The page as an accessibility tree, each element it can act on numbered for the tools below |
| `browserClick` | Click an element from the snapshot, with real mouse events |
| `browserType` | Type into an element, or the focused one. Short text goes in key by key, so fields that turn each entry into a chip take it |
| `browserPressKey` | Press a key or a combination: Enter, Tab, Escape, arrows, Shift+Tab, Cmd/Ctrl+A and so on |
| `browserWaitFor` | Wait until text appears or disappears, or the address changes, and return the moment it does |
| `browserNavigate` | Go to an address, or back, forward or reload, and wait for the page. With several tabs linked, the agent must say which |
| `browserUpload` | Upload files into the page's file field, upload button or drop zone; files from outside its project wait for your approval — [above](#uploading-files) |
| `browserScreenshot` | What the tab shows, as an image |
| `browserEval` | Run a JavaScript expression in the page and return its value |

Clicks, typing, key presses and navigation wait for the page to settle (a page load finished and its requests quiet, up to a few seconds), so an agent can take its next step straight away instead of guessing how long to sleep. Settling needs extension 0.2.2, and `browserWaitFor` maiTerm 3.13.0.

Console and network records start when the agent first uses the tab, so for a bug that happens on load, the agent reloads the page first. The extension keeps the last 200 console messages and 300 requests per linked tab, in memory, and drops them when the link ends.

## Worth knowing

- **The debugging bar stays while tabs are linked.** The extension stays attached so it records console errors and requests while you use the page yourself; that is what lets an agent read the errors from a bug you just reproduced. If the bar bothers you, Chrome hides it when started with `--silent-debugger-extension-api`, which hides it for every extension, so use it knowingly.

- **A password manager's popup makes way for the agent.** Password managers such as 1Password show their autofill menu inside the page as their own extension's frame, and Chrome lets no extension work in a tab while another extension's frame is in it. From version 0.11.0 the extension keeps 1Password's menu from opening while an agent is acting, and takes a password manager's popup out of the page if one is in the way. On the tab you are looking at it waits a few seconds first, it leaves the popup alone while the agent is only waiting for you (to sign in, say), and it never closes a menu or save offer you have clicked into. An open "Save login?" offer can be cleared too, and 1Password may then make no new offer on that page until it is reloaded. A frame from any other kind of extension is left alone: the agent asks you to dismiss it. Agents are told never to fill in sign-in forms or type credentials: they ask you to sign in yourself.

  To stop the menu appearing on fields altogether, turn off the password manager's in-page suggestions and keep filling from its toolbar icon or keyboard shortcut. In 1Password: open the extension's **Settings → Autofill & save**, and under **Suggestions** turn off **Show autofill suggestions when a field is selected**. Leave **Offer to fill and save logins and other items in fields** on; turning it off also stops 1Password filling at all.
- **It acts as you.** Clicking "Delete" in a linked tab deletes, in your account. Link a tab you're happy for the agent to work in, and say what it may and may not do.
- **Agent tabs only.** The popup lists maiTerm tabs running an agent, not shells or stack services. In a [Hive](/features/hive/), it offers the Queen, labelled **Queen**, and never a sandboxed worker.
