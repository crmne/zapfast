# Live-account verification checklist (maintainer — all PENDING)

Nothing in this list has been executed by the agent. Every item
requires your designated test WhatsApp account and your presence.
Work top to bottom; note pass/fail and any log lines in the
test-profile log (`<profile>/state/whatsappRust/whatsappRust.log`)
next to each item. Stop and report if a step behaves differently
than described — do not work around it silently.

## 0. Launch (isolated profile)

```sh
cargo build --release --locked        # from the repo root, once
scripts/run-test-profile.sh           # prints binary, version, revision, dirs, PID
```

The launcher prints the exact profile layout and refuses
real-profile roots. It uses the shared login keyring with a
per-profile credential (see script header) — your daily
whatsappRust/ZapFast profiles are not read or modified.

With the app running, in a second terminal:

```sh
scripts/monitor-resources.sh $(pgrep -n whatsappRust) 5 0 ~/.cache/monitor.csv \
  ~/.local/share/whatsappRust-test-profile/default/state
```

## 1. Pairing and first load

- [ ] QR screen appears; scan with the test account's phone.
- [ ] "Linked devices" on the phone shows whatsappRust with a
      sensible name/icon.
- [ ] Chat list populates; contacts and group names resolve
      (may take a minute on first sync).
- [ ] Open several chats; history loads; scroll to top loads
      older history from the phone.

## 2. Messaging basics

- [ ] Send and receive text (both directions); ticks advance
      delivered → read.
- [ ] Send/receive image, document, sticker, voice message;
      voice plays in-app; image opens full-size.
- [ ] Edit a sent message; delete for everyone; react; reply to
      a specific message (quote jump lands on it).
- [ ] Search a word; opening a result lands on the message.

## 3. Notifications and presence

- [ ] Message arrives while focused on that chat: no banner.
- [ ] While unfocused / another chat open: banner + sound per
      Settings; clicking it opens the right chat and message.
- [ ] While minimized: banner arrives; monitor shows ~0 % CPU.
- [ ] While hidden in tray (close window, keep running on):
      banner arrives; tray icon/badge correct.

## 4. Connection loss and recovery

- [ ] Laptop Wi-Fi off 1 min: offline state shown, sends queue.
- [ ] Wi-Fi back: reconnects by itself, queued sends flush once,
      no duplicates, no missed incoming (phone shows delivered).
- [ ] Phone offline while laptop online: messages sent from
      laptop queue and deliver when phone returns (if WhatsApp
      behaves that way for linked devices) — record what happens.

## 5. History navigation stress

- [ ] Open your longest chat; scroll to the very top (loads
      older), then Ctrl+End (jump to latest) — lands on newest.
- [ ] Scroll up/down repeatedly across long distances; no blank
      bubbles, no duplicated messages, no stuck spinners.
- [ ] While reading old history, have the second phone send
      20+ messages: they must not appear/disappear incorrectly;
      scrolling to the bottom must show them in order.
- [ ] Kill and relaunch the app mid-scroll: chat reopens with
      history intact, draft text preserved.

## 6. Restart, session and archive integrity

- [ ] Quit fully (tray Quit), relaunch same profile: no re-link
      needed; chats/history/unread intact.
- [ ] Lock the app (Settings → App lock), relaunch: locked
      screen; wrong password throttles; correct unlocks.
- [ ] Check the log for the session contains no message bodies,
      phone numbers or QR payloads.

## 7. Unlink behavior

- [ ] Unlink from the app (Settings/account menu): linked device
      disappears from the phone; app returns to QR screen.
- [ ] Re-link the same test account: history re-syncs; archive
      from the previous link is either reused correctly or
      rebuilt — record which, and that nothing is duplicated.

## 8. Resource sanity during the above

- [ ] Leave minimized 10 min with the monitor running: CPU ≈0 %,
      RSS/PSS flat (attach the CSV to your report).
- [ ] Restore: window usable immediately, no multi-second freeze.

Record: date, commit (`git rev-parse --short HEAD` in the repo),
each item pass/fail, and attach `monitor.csv` + the test-profile
log if anything failed.
