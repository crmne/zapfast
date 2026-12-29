---
title: Download
description: Get ZapFast for Linux, macOS, or Windows, with install instructions for each.
nav_order: 1
seo:
  title: Download for Linux, macOS, and Windows
---

{% assign v = site.zapfast_version %}
{% assign name = site.release_asset_prefix %}
{% assign app = site.release_app_name %}
{% assign base = "https://github.com/crmne/zapfast/releases/download/v" | append: v %}

The current version is **v{{ v }}**.

## Linux

Run this in a terminal:

```sh
curl -fsSL https://zapfast.rocks/install | sh
```

It adds Plenty's signed package repository at `pkgs.plenty.is` to apt, dnf,
zypper or pacman and installs {{ app }}, so it updates with the rest of your
system. It works on Debian, Ubuntu, Fedora, openSUSE, Arch and the
distributions built on them. It asks for your password through `sudo` and
prints each command as it runs it. To see the commands without running them,
add `-s -- --dry-run` after `sh`.

{{ app }} needs glibc 2.35 and libpipewire 0.3.53 or newer: Debian 12, Ubuntu
22.10, Fedora 37 or a newer release of each. Ubuntu 22.04 has a new enough
glibc, but its PipeWire is too old.

## macOS

Run the same command in Terminal:

```sh
curl -fsSL https://zapfast.rocks/install | sh
```

With [Homebrew](https://brew.sh) it installs {{ app }} through Homebrew.
Without it, use the [Mac disk image](#mac-disk-image). One app runs on both
Apple Silicon and Intel.

## Windows

Download and run the installer. It needs no administrator rights and adds
{{ app }} to the Start menu. Most PCs want the first one; the second is for
PCs with an ARM processor, such as Snapdragon laptops:

- [Windows installer (most PCs)]({{ base }}/{{ name }}-v{{ v }}-x86_64-pc-windows-msvc.msi)
- [Windows installer (ARM PCs)]({{ base }}/{{ name }}-v{{ v }}-aarch64-pc-windows-msvc.msi)

It may finish without a setup wizard or a completion message. Search for
{{ app }} in the Start menu to open it. SmartScreen may warn about an unknown
publisher on first run: choose **More info**, then **Run anyway**.

{{ app }} draws with OpenGL and needs a graphics driver with OpenGL 2.1 or
newer. The Microsoft Basic Display Adapter, some virtual machines and some
remote desktop sessions offer none, and Windows then shows a message instead
of starting {{ app }}. Install the driver from the maker of your graphics chip.

{{ app }} 0.22.1 and older also need Microsoft's
[Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist).
If Windows reports that `VCRUNTIME140.dll` or `MSVCP140.dll` is missing,
install the one for your PC's processor (x64 or ARM64), or update {{ app }}.

## If the installer doesn't work

These install one release by hand. Most don't update with your system:
{{ app }} tells you when a new version is out (see
[Updates](/settings-and-files/#updates)). Every file is listed with its
SHA-256 in [checksums.txt]({{ base }}/checksums.txt). Older versions are on
the [releases page](https://github.com/crmne/zapfast/releases).

### Mac disk image

[Download for Mac]({{ base }}/{{ name }}-v{{ v }}-macos-universal.dmg), open
it and drag **{{ app }}** to **Applications**. It is signed and notarized by
Apple, so it opens without changing any security setting. Homebrew users can
run `brew install --cask crmne/tap/zapfast` themselves.

### Windows ZIP

To run {{ app }} without installing it, extract a ZIP and open
`{{ name }}.exe`.

- [Windows ZIP (most PCs)]({{ base }}/{{ name }}-v{{ v }}-x86_64-pc-windows-msvc.zip)
- [Windows ZIP (ARM PCs)]({{ base }}/{{ name }}-v{{ v }}-aarch64-pc-windows-msvc.zip)

### Debian and Ubuntu

- [DEB package (Intel and AMD, 64-bit)]({{ base }}/{{ name }}_{{ v }}_amd64.deb)
- [DEB package (ARM, 64-bit)]({{ base }}/{{ name }}_{{ v }}_arm64.deb)

```sh
sudo apt install ~/Downloads/{{ name }}_{{ v }}_amd64.deb   # or _arm64.deb
```

### Fedora and openSUSE

- [RPM package (Intel and AMD, 64-bit)]({{ base }}/{{ name }}-{{ v }}-1.x86_64.rpm)
- [RPM package (ARM, 64-bit)]({{ base }}/{{ name }}-{{ v }}-1.aarch64.rpm)

```sh
sudo dnf install ~/Downloads/{{ name }}-{{ v }}-1.x86_64.rpm      # or .aarch64.rpm
```

On openSUSE, add the key that signs the packages first, or zypper refuses the
file:

```sh
sudo rpm --import https://pkgs.plenty.is/rpm/plenty.asc
sudo zypper install ~/Downloads/{{ name }}-{{ v }}-1.x86_64.rpm   # or .aarch64.rpm
```

### Arch Linux

{{ app }} is also in the [AUR](https://aur.archlinux.org/packages/{{ name }}-bin):

```sh
yay -S {{ name }}-bin    # the released build, ready made
yay -S {{ name }}        # the release, built from source
yay -S {{ name }}-git    # built from the latest commit
```

### Gentoo

Enable and sync the [GURU overlay](https://wiki.gentoo.org/wiki/Project:GURU/Information_for_End_Users)
first. Portage cannot find `gui-apps/zapfast` until GURU is set up:

```sh
sudo emerge --ask gui-apps/zapfast
```

### Flatpak

Download the [{{ app }} Flatpak]({{ base }}/{{ name }}-v{{ v }}-x86_64.flatpak)
(x64) and install it:

```sh
flatpak install --user ~/Downloads/{{ name }}-v{{ v }}-x86_64.flatpak
```

It runs in Flatpak's sandbox. It reaches the network, sound, the camera and
microphone, the keyring and notifications, but not your files, which you
attach through the system's file picker. {{ app }} is not on Flathub yet.

### AppImage

- [AppImage (Intel and AMD, 64-bit)]({{ base }}/{{ name }}-{{ v }}-x86_64.AppImage)
- [AppImage (ARM, 64-bit)]({{ base }}/{{ name }}-{{ v }}-aarch64.AppImage)

Make it executable and run it. It needs FUSE; without FUSE, start it with
`--appimage-extract-and-run`. It does not update itself: download the new
file when {{ app }} says a release is out, or use a tool such as
[AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate), which
downloads only what changed. That works for releases after 0.22.2; replace an
older file by hand once.

### Other distributions

- [Linux archive (Intel and AMD, 64-bit)]({{ base }}/{{ name }}-v{{ v }}-x86_64-unknown-linux-gnu.tar.gz)
- [Linux archive (ARM, 64-bit)]({{ base }}/{{ name }}-v{{ v }}-aarch64-unknown-linux-gnu.tar.gz)

Each holds the binary, the desktop file and the icon. {{ app }} needs the
standard egui libraries, ALSA and libpipewire 0.3.53 or newer: `libglvnd`,
`libxkbcommon`, `wayland`, `libx11`, `alsa-lib` and `libpipewire` (on Debian
or Ubuntu: `libasound2t64`, `libpipewire-0.3-0t64`, `libgl1`,
`libxkbcommon0`, `libwayland-client0`). Sound goes to PipeWire, else to
PulseAudio, else to ALSA. Emoji come from the desktop's colour emoji font
when one is installed (`noto-fonts-emoji`, or `fonts-noto-color-emoji` on
Debian), else from the copy {{ app }} bundles. The file picker uses
`xdg-desktop-portal`.

### Build from source

Follow [Getting started](/getting-started/#install) for the toolchain,
libraries and commands.

### Nix

Install from the flake:

```sh
nix profile install github:crmne/zapfast
```

NixOS configurations can add the repository as a flake input and include
`inputs.zapfast.packages.${pkgs.system}.default` in
`environment.systemPackages`.

#### Home Manager

The flake's [Home Manager](https://github.com/nix-community/home-manager)
module installs {{ app }} and declares its settings:

```nix
imports = [ inputs.zapfast.homeManagerModules.default ];

programs.zapfast = {
  enable = true;
  settings = {
    check_for_updates = false;
    message_sound = "none";
  };
};
```

`settings` takes the keys of `settings.json` (see
[Settings & Files](/settings-and-files/)). They are merged into the file on
every activation, so the window size, recent emoji, and lock verifiers the app
keeps there are left alone. A declared key that is changed in the app is reset
on the next activation. Per-account preferences such as read receipts and
notifications live in each account's own file and cannot be declared here.
Each linked number keeps its own theme: a declared `theme` or `custom_theme`
that differs from the one {{ app }} last saved becomes the theme of the number
on screen when {{ app }} next starts. A local
palette wins over `theme`, so declare a built-in theme together with
`custom_theme = null;`, and `theme = "system";` together with
`messages_theme = false;` so a saved Messages choice does not come back.
Restart {{ app }} after activating: it reads the file at start, and its next
save writes back the values it already had.

Values in `settings` are copied to the Nix store, which every user on the
computer can read, so keep secrets such as proxy credentials or a GIPHY key
out of it. Either set them in the app and leave them undeclared, or name a
file for each key in `secretFiles`, for example one that sops-nix or agenix
decrypts. The module reads those files when it activates:

```nix
programs.zapfast.secretFiles.proxy = config.sops.secrets.zapfast-proxy.path;
```
