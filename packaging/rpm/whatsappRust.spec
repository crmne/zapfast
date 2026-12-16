# whatsappRust built from its release source, for openSUSE OBS. Cargo fetches the
# locked dependencies while building, so the OBS package needs network access
# during builds. On Fedora it makes the last build of the retired COPR
# (paolino/whatsappRust), which moves its users to pkgs.plenty.is: see the bridge
# below and PACKAGING.md.

Name:           whatsappRust
Version:        @VERSION@
%if 0%{?fedora}
# Below the pkgs.plenty.is build of the same version (release 1), so dnf
# replaces this one with it as soon as that repository has it.
Release:        0.1%{?dist}
%else
Release:        1%{?dist}
%endif
Summary:        Fast native WhatsApp client
License:        MIT
URL:            https://github.com/chandan0000001/whatsappRust
Source0:        https://github.com/chandan0000001/whatsappRust/archive/refs/tags/v%{version}.tar.gz#/%{name}-%{version}.tar.gz

# ring compiles its own C, and LTO objects in its archive leave the link
# without ring_core_* symbols, as on Arch.
%global _lto_cflags %{nil}
# The binary is stripped of its source paths below; debuginfo would only
# carry them back.
%global debug_package %{nil}

ExclusiveArch:  x86_64 aarch64
BuildRequires:  rust >= 1.98
BuildRequires:  cargo
BuildRequires:  cmake
BuildRequires:  clang
BuildRequires:  clang-devel
BuildRequires:  gcc-c++
BuildRequires:  perl
BuildRequires:  pkgconfig(alsa)
BuildRequires:  pkgconfig(libpipewire-0.3)
# whatsappRust opens these libraries while running (OpenGL, the window system and
# the keyboard), so rpmbuild cannot see them. They are required by library
# name, which Fedora and openSUSE share, not by package name, which they do
# not (libX11 and libX11-6). rpmbuild adds the linked ones (sound, the C++
# runtime) itself. Both architectures are 64-bit.
Requires:       libGL.so.1()(64bit)
Requires:       libEGL.so.1()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libxkbcommon-x11.so.0()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libwayland-cursor.so.0()(64bit)
Requires:       libwayland-egl.so.1()(64bit)
Requires:       libX11.so.6()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libXrandr.so.2()(64bit)
Recommends:     google-noto-color-emoji-fonts
Recommends:     xdg-desktop-portal
Provides:       fastsapp = %{version}-%{release}
Obsoletes:      fastsapp < %{version}-%{release}
%if 0%{?fedora}
Requires(post): coreutils
Requires(post): grep
Requires(post): sed
%endif

%description
whatsappRust is a native WhatsApp client for the desktop, written in Rust with
egui: no browser engine, about 200 MB of memory when idle. It links as a
companion device of your phone and keeps your chats in an encrypted local
archive.

%prep
%autosetup -n %{name}-%{version}

%build
export CARGO_TARGET_DIR=target
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=%{_builddir}=/"
cargo build --locked --release

%install
install -Dm755 target/release/whatsappRust %{buildroot}%{_bindir}/whatsappRust
install -Dm644 packaging/applications/io.github.chandan0000001.whatsappRust.desktop %{buildroot}%{_datadir}/applications/io.github.chandan0000001.whatsappRust.desktop
install -Dm644 packaging/icons/whatsappRust.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/whatsappRust.svg
install -Dm644 contrib/omarchy/whatsappRust.json.tpl %{buildroot}%{_datadir}/whatsappRust/omarchy/whatsappRust.json.tpl
install -Dm755 contrib/omarchy/whatsappRust-theme %{buildroot}%{_datadir}/whatsappRust/omarchy/whatsappRust-theme

%if 0%{?fedora}
# The COPR bridge: adds the pkgs.plenty.is repository and its key, unowned,
# and turns the COPR off. The script is the file the tests run.
%post -f packaging/rpm/copr-bridge.sh
%endif

%files
%license LICENSE THIRD-PARTY-NOTICES.md
%doc README.md
%{_bindir}/whatsappRust
%{_datadir}/applications/io.github.chandan0000001.whatsappRust.desktop
%{_datadir}/icons/hicolor/scalable/apps/whatsappRust.svg
%{_datadir}/whatsappRust/

%changelog
* @DATE@ Carmine Paolino <carmine@paolino.me> - @VERSION@-1
- whatsappRust @VERSION@: https://github.com/chandan0000001/whatsappRust/releases/tag/v@VERSION@
