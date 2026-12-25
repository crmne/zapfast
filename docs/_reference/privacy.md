---
title: Privacy
description: What ZapFast stores, which servers it contacts and when, and how to delete everything.
nav_order: 2
---

ZapFast has no telemetry, no analytics, no crash reports, no advertising, and
no server or account of its own. Its makers receive nothing about you, your
chats, or how you use it.

## What is stored

Everything ZapFast keeps is on your computer:

- **Messages, chats, and contacts** are in an encrypted database. Its key is a
  random one kept in your system's keyring: Secret Service on Linux, Keychain
  on macOS, or Credential Manager on Windows.
- **Session keys, attachments, profile pictures, stickers, and settings** are
  ordinary files, not encrypted by ZapFast. Use full-disk encryption to protect
  them.
- **Logs** record warnings, errors, and technical details such as a call's
  audio and video statistics, never message contents, phone numbers, or keys.
  They stay on your computer unless you send them to someone.

[Settings & Files](/settings-and-files/#file-locations) lists where each file
is.

## What it connects to

- **WhatsApp**, whenever ZapFast runs: messages, media, profile pictures, and
  calls. Chats and calls are end-to-end encrypted, channels are not, and
  WhatsApp handles your account under
  [its own privacy policy](https://www.whatsapp.com/legal/privacy-policy).
- **GitHub**, when ZapFast starts and then once a day, to ask for the newest
  version, and to download an update. Turn off **Check for updates** in
  Settings to stop the asking.
- **A website whose link you write** in a new message, and the site that hosts
  its picture, to make the preview. This happens when you pause typing, before
  you send. ZapFast makes no previews while **Disable link previews** is on in
  WhatsApp on your phone. Links you receive are not contacted until you open
  them.
- **GIPHY**, only when you open the GIF tab: your search words, the pictures
  you see, and an API key.
- **Signal's sticker server**, only when you import a Signal sticker pack.

Each of them sees your IP address, or your proxy's if you set one. Call audio
and video always go straight to WhatsApp's relays, without the proxy. Opening
a link or a file hands it to your browser or another app, which follows its own
rules.

This website counts visits with Plausible, on a server run by ZapFast's author.
The app does not.

## Deleting everything

1. In **Settings > Account**, choose **Unlink this computer**, or **Remove this
   account** for each number while several are linked. This deletes its
   messages, contacts, session keys, attachments, and profile pictures from
   this computer. Your phone keeps its own.
2. Quit ZapFast and uninstall it.
3. Delete its settings, state, and cache folders, listed in
   [Settings & Files](/settings-and-files/#file-locations). They still hold
   your settings, logs, and saved stickers.
4. In your system's keyring, delete the entries named `rocks.zapfast.ZapFast`.

Files you saved, chats you exported, and downloads in a folder you chose stay
until you delete them. What WhatsApp holds is deleted through WhatsApp.
