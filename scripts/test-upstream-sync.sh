#!/usr/bin/env bash
# Tests for scripts/upstream-sync.sh using only temporary git repositories.
# No network, no real remotes, no state outside the temp directory.
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok: $*"; }

export GIT_AUTHOR_NAME=Tester GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=Tester GIT_COMMITTER_EMAIL=test@example.invalid
export UPSTREAM_SYNC_UPSTREAM_URL="$TMP/upstream-src"

mkdir -p "$TMP/upstream-src"
git -C "$TMP/upstream-src" init -q -b main
( cd "$TMP/upstream-src"
  echo base > app.txt; git add .; git commit -q -m base
  echo upstream-change > feature.txt; git add .; git commit -qm "upstream feature"
  git tag v9.9.9 )

git clone -q --no-local "$TMP/upstream-src" "$TMP/fork" 2>/dev/null
cd "$TMP/fork"
git config user.name Tester; git config user.email test@example.invalid
git remote add upstream "$TMP/upstream-src"
git remote set-url --push upstream no_push
git config remote.upstream.tagOpt --no-tags
git checkout -qb develop
echo fork-local > fork.txt; git add .; git commit -q -m "fork change"
# Simulate this fork's namespaced tags.
git fetch -q upstream '+refs/tags/*:refs/upstream/tags/*'
MAIN_BEFORE="$(git rev-parse main)"

SYNC="$ROOT/scripts/upstream-sync.sh"
run() { UPSTREAM_SYNC_FORK_URL="" "$SYNC" "$@"; }

out="$(run status)"; echo "$out" | grep -q "branch:.*develop" && ok status || fail status
run check >/dev/null && ok check || fail check

out="$(run preview v9.9.9)"
echo "$out" | grep -q "preview only" && ok preview || fail preview

run prepare v9.9.9 >/dev/null && ok prepare || fail prepare-prepare
[ "$(git rev-parse main)" = "$MAIN_BEFORE" ] || fail "prepare merged into main"
[ -d .worktrees/upstream-* ] || fail "worktree missing"
ok "main untouched by prepare"

# Prepared branch carries upstream change + our change; develop does not.
run report "$TMP/report.md" >/dev/null && grep -q "No merge into main" "$TMP/report.md" && ok report || fail report

run abort >/dev/null && ok abort || fail abort
[ ! -d .worktrees/upstream-* ] 2>/dev/null || fail "abort left worktree"
[ "$(git rev-parse main)" = "$MAIN_BEFORE" ] || fail "abort touched main"
ok "abort cleans up"

# Unknown ref is an error, not a silent success.
if run preview does-not-exist 2>/dev/null; then fail "preview accepted bad ref"; else ok "bad ref rejected"; fi

echo "ALL upstream-sync tests passed"
