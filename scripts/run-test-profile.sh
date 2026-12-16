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
  *"/whatsappRust"|*"/zapfast"*|"$HOME"/.local/share/whatsappRust)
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
echo "  config:        $XDG_CONFIG_HOME/whatsappRust"
echo "  state:         $XDG_STATE_HOME/whatsappRust (session.db, archive.db)"
echo "  cache:         $XDG_CACHE_HOME/whatsappRust"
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

echo "launching… (Ctrl-C stops the test instance; profile data is kept)"
"$binary" &
child=$!
echo "  pid:           $child"
wait "$child"
