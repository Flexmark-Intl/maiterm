---
title: Privacy Policy — maiLink
description: What the maiLink phone app sends, where it goes, and what it keeps.
---

Last updated: 17 December 2026

## The short version

maiLink is a remote control for maiTerm, the app on your own computer. It talks to that computer
over your local network, and to nothing else of ours, except to deliver notifications if you turn
them on. It has no account, no analytics, no ads and no tracking. We don't collect your data.

## Talking to maiTerm

When you pair, maiLink scans a QR code that maiTerm shows. From then on it connects straight to
that computer on your local network, over an encrypted connection pinned to that computer's own
certificate. Your conversations with your agents, their questions, your answers, the files you
send and the files they show you travel between your phone and your computer only.

At pairing maiLink tells maiTerm this phone's name, model and iOS version, so maiTerm can list
which phone is which. That stays on your computer.

Anything you send to an agent goes, like anything you type into maiTerm, to that agent and from
there to its AI provider (for example Anthropic or OpenAI) as part of its conversation. That
provider's policy governs what happens to it there.

## Notifications

Notifications are optional, and off until you turn them on. When they are on:

- maiLink gives your phone's notification token to your maiTerm, along with a key our push relay
  issues for this phone, so only your maiTerm can ring it.
- When an agent needs you, maiTerm sends our relay the token, the agent tab's name, the kind of
  event (a question, a permission, a finished turn) and your computer's name. The relay passes
  it to Apple's or Google's notification service, through maiSoft's push server, and your phone
  shows the tab's name and "Needs your answer" or similar.
- No message text, code or file ever goes into a notification. maiLink fetches the details from
  your computer when you open it.
- Our relay keeps no record of the notifications it passes on. maiSoft's push server keeps your
  phone's notification token so it can deliver to it, and deletes it once Apple or Google reports
  it no longer works or after 180 days without use. It clears a notification's text after 7 days
  and its delivery record after 30.

Turning notifications off in maiLink or in your phone's Settings stops them.

## What maiLink stores on your phone

The pairing with your computer (its address and certificate fingerprint, and the key it issued
this phone), your settings (theme, notification choices, app lock) and a cache of files you
opened. Deleting the app deletes all of it. Unpairing in maiTerm makes the phone's key useless.

## Permissions it asks for

- **Camera**: to scan the pairing QR code, or take a photo to send to an agent.
- **Photos**: to attach a picture or video you choose.
- **Local network**: to reach maiTerm on your network.
- **Face ID**: optional, to lock the app.
- **Notifications**: optional, as above.

## Children

maiLink is a developer tool and isn't directed at children.

## Changes and contact

If this policy changes, the date at the top changes with it. Questions: open an issue at
https://github.com/Flexmark-Intl/maiterm/issues

maiLink is published by maiSoft (Flexmark International LLC).
