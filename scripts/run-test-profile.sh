#!/usr/bin/env bash
# run-test-profile.sh — launch whatsappRust with a fully isolated test profile.
#
# Isolation is by XDG dirs, not HOME alone: config/state/cache/runtime all
# point inside the profile, so paths, session db, encrypted archive and
# caches live there. Two things intentionally stay shared with the login
# session (documented, not hidden): the D-Bus session bus (notifications,
# tray, portals need it) and the OS keyring service name — archive keys are
# stored per credential derived from each profile's state-folder hash, so
# test-profile keys never collide with or overwrite the daily profile's,
# but lookups do go to the same login keyring.
#
# Usage:
#   scripts/run-test-profile.sh [--dry-run] [binary]
# Environment:
#   WHATSAPPRUST_TEST_PROFILE   profile root (default: $XDG_DATA_HOME/whatsappRust-test-profile
#                               or ~/.local/share/whatsappRust-test-profile)
#   WHATSAPPRUST_TEST_NAME      suffix for a named profile (default: default)
#
# The script never deletes anything and refuses profile roots that look
# like the real default profile.
set -euo pipefail

dry_run=0
binary=""
for arg in "$@"; do
  case "$arg" in
    --dry-run) dry_run=1 ;;
    *) binary="$arg" ;;
  esac
done
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
binary="${binary:-$repo_root/target/release/whatsappRust}"

name="${WHATSAPPRUST_TEST_NAME:-default}"
case "$name" in
  *[!a-zA-Z0-9_-]*|'') echo "bad WHATSAPPRUST_TEST_NAME: $name" >&2; exit 2 ;;
esac
if [ -n "${WHATSAPPRUST_TEST_PROFILE:-}" ]; then
  profile="$WHATSAPPRUST_TEST_PROFILE"
else
  profile="${XDG_DATA_HOME:-$HOME/.local/share}/whatsappRust-test-profile/$name"
fi

# Refuse anything that looks like a real daily profile.
case "$profile" in
  *"/whatsapprust"|*"/zapfast"*|"$HOME"/.local/share/whatsappRust)
    echo "refusing non-test profile root: $profile" >&2
    exit 2
    ;;
esac
case "$profile" in
  /*) ;;
  *) echo "profile must be an absolute path: $profile" >&2; exit 2 ;;
esac

[ -x "$binary" ] || { echo "binary not found or not executable: $binary (build first: cargo build --release --locked)" >&2; exit 2; }

revision="$(git -C "$repo_root" rev-parse --short HEAD 2>/dev/null || echo unknown)"
version="$("$binary" --version 2>/dev/null || echo unknown)"

orig_runtime="${XDG_RUNTIME_DIR:-}"
# Preserve the caller's desktop XDG environment so external apps (file manager,
# browser) opened from the test instance still see the user's KDE/Qt/desktop
# theme and profile while whatsappRust itself remains isolated below.
export WHATSAPPRUST_HOST_XDG_ACTIVE=1
export WHATSAPPRUST_HOST_XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-}"
export WHATSAPPRUST_HOST_XDG_DATA_HOME="${XDG_DATA_HOME:-}"
export WHATSAPPRUST_HOST_XDG_STATE_HOME="${XDG_STATE_HOME:-}"
export WHATSAPPRUST_HOST_XDG_CACHE_HOME="${XDG_CACHE_HOME:-}"
export WHATSAPPRUST_HOST_XDG_RUNTIME_DIR="$orig_runtime"

export XDG_CONFIG_HOME="$profile/config"
export XDG_DATA_HOME="$profile/data"
export XDG_STATE_HOME="$profile/state"
export XDG_CACHE_HOME="$profile/cache"
export XDG_RUNTIME_DIR="$profile/runtime"

echo "whatsappRust test profile"
echo "  binary:        $binary"
echo "  version:       $version"
echo "  build-revision: $revision"
echo "  profile root:  $profile"
echo "  config:        $XDG_CONFIG_HOME/whatsapprust"
echo "  state:         $XDG_STATE_HOME/whatsapprust (session.db, archive.db)"
echo "  cache:         $XDG_CACHE_HOME/whatsapprust"
echo "  runtime:       $XDG_RUNTIME_DIR"
echo "  keyring:       service io.github.chandan0000001.whatsappRust, credential per profile folder hash (shared login keyring, disjoint entries)"

if [ "$dry_run" = 1 ]; then
  echo "dry-run: not launching"
  exit 0
fi

# Another instance with THIS profile's runtime dir would receive our
# single-instance verb instead of a second window — that's the app's own
# protection, and it also means a mistaken launch against a profile whose
# app is already running just surfaces that window. Nothing to do here.
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME"
chmod 700 "$XDG_RUNTIME_DIR" || true
# Wayland/PulseAudio sockets live in the real runtime dir by relative
# name; without links the compositor connection fails outright
# (WinitEventLoop NoCompositor). Link them in — the app's own
# instance lock/socket stays private to this profile's runtime.
if [ -n "$orig_runtime" ] && [ "$orig_runtime" != "$XDG_RUNTIME_DIR" ]; then
  if [ -n "${WAYLAND_DISPLAY:-}" ] && [ "${WAYLAND_DISPLAY#/}" = "$WAYLAND_DISPLAY" ] \
      && [ -e "$orig_runtime/$WAYLAND_DISPLAY" ]; then
    ln -sf "$orig_runtime/$WAYLAND_DISPLAY" "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
  fi
  for pw_sock in pipewire-0 pipewire-0-manager; do
    if [ -e "$orig_runtime/$pw_sock" ]; then
      ln -sf "$orig_runtime/$pw_sock" "$XDG_RUNTIME_DIR/$pw_sock"
    fi
  done
  if [ -e "$orig_runtime/pulse/native" ]; then
    mkdir -p "$XDG_RUNTIME_DIR/pulse"
    ln -sf "$orig_runtime/pulse/native" "$XDG_RUNTIME_DIR/pulse/native"
  fi
  if [ -e "$orig_runtime/atspi" ]; then
    ln -sfn "$orig_runtime/atspi" "$XDG_RUNTIME_DIR/atspi"
  fi
fi

echo "launching… (Ctrl-C stops the test instance; profile data is kept)"
"$binary" &
child=$!
echo "  pid:           $child"
wait "$child"
