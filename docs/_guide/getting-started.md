---
title: Getting Started
description: Install ZapFast, link your phone, and load chat history.
nav_order: 2
---

## Install

The [Download page](/download/) has packages and archives for Linux,
macOS, and Windows.

Or build from source with a recent stable [Rust](https://rustup.rs):

```sh
git clone https://github.com/crmne/zapfast zapfast
cd zapfast
cargo install --path .
zapfast
```

On Linux, `cargo install` puts the binary on your `PATH` but does not add a
launcher entry. To get one (ZapFast under your application launcher, with its
own icon and no terminal), install a release build instead:

```sh
cargo build --release --locked
packaging/install-user.sh
```

This installs the binary, the icon, and a desktop file under `~/.local` (or
`$PREFIX`) and writes that desktop file's `Exec=` as the quoted full path to the
binary it just installed, so the entry works even when `~/.local/bin` is not on
the session's `PATH`. `install-user.sh` is Linux-only; on macOS and Windows a
source build has no launcher integration.

The build needs a C/C++ toolchain, CMake, and Perl (for the bundled
OpenSSL); `rust-toolchain.toml` pins the Rust version. On Linux it also needs
egui's development libraries, ALSA, and PipeWire with clang (the PipeWire
output's bindings are generated at build time). libopus and the H.264 decoder
build from source. On Arch Linux:

```sh
sudo pacman -S --needed alsa-lib pipewire clang libxkbcommon wayland cmake perl
```

On Debian 13, Ubuntu 24.04 or newer:

```sh
sudo apt install build-essential cmake perl clang libclang-dev libasound2-dev libpipewire-0.3-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

With Nix, `nix develop` provides the toolchain and every native dependency,
and `nix run .#zapfast` builds and runs it.

The packaged desktop entry is `packaging/applications/zapfast.desktop`;
`packaging/install-user.sh` derives the user copy above from it.

## Link with your phone

On first launch, ZapFast follows your system appearance. Choose another theme
in **Settings > Appearance**; ZapFast remembers your choice.

ZapFast links as a companion device, like WhatsApp Web. Start it and either:

- scan the QR code with your phone (WhatsApp, **Settings**, **Linked
  devices**, **Link a device**). The phone's camera app also reads the code
  and opens **Linked devices** in WhatsApp, or
- click **Link with phone number** and enter the eight-character code on your
  phone.

If your network blocks WhatsApp, no code appears. Click the gear in the corner
of the linking screen (or press `Ctrl+,`) and set a proxy under **Settings >
System > Proxy** first.

The link survives restarts. Your phone does not need to stay on the same
network or be online to read messages already stored in ZapFast.

Several numbers can stay linked in one window. Click your own picture at the
bottom of the rail beside the chat list to switch between them or to add
another (**Settings >
Account > Add account** works too); a dot on it means another number has
unread chats. `Ctrl+Shift+A` (Command+Shift+A on macOS) switches to the next
number. Each number keeps its own keys, archive, media, and
notification, receipt, download, and wallpaper settings. To silence a number
without unlinking it, click the bell beside it in the switcher: it stays
connected and its chats stay readable, but it sends no desktop notifications
until you click the bell again. A muted number shows a crossed-out bell there,
and its unread chats count toward neither the dot nor the app icon's badge.

With two or more numbers linked, the inbox button in the rail lists the
unread chats of every number in one place, newest first, with the number's own
picture on each chat's avatar. Clicking a chat switches to its number and
opens it there; a chat you opened from the list stays in it, read, until you
leave the list. `Ctrl+1` to `Ctrl+9` and
`Alt+Up`/`Alt+Down` move through its rows the same way. **Back**, Escape, or
any other rail button but Settings leaves the list.

## Message history

The linking screen asks how much chat history you want: **Recent** (the last
few months), **1 year**, or **3 years**, which is chosen for you. Your phone
decides what it sends. WhatsApp documents no limit, but phones have been seen
to stop at about 3 years. Picking another amount shows a new code.

After linking, the phone sends that history. The chat list appears within
seconds. Messages can take a few minutes to finish loading, and longer the more
history you chose. ZapFast stores
new messages in its own archive. When you scroll past the stored history,
ZapFast asks your phone for older messages. The phone must be online. If it
does not answer, ZapFast says so, and takes the warning back once it does. When an
older page arrives, the message you are reading stays where it is, so you can
keep scrolling up from the same spot.

WhatsApp takes the amount only while linking. To get more history for a number
that is already linked, add it again with **Add account** and pick **3 years**.
Once its chats have loaded, remove the old account. Removing an account deletes
its messages from this computer, so check first that the new one has what you
want to keep.

## Try it in your own chat

Use WhatsApp's **Message yourself** chat to try messages, reactions, edits,
voice messages, and attachments privately.
