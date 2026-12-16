#!/usr/bin/env bash
# upstream-sync.sh - safely track crmne/zapfast from this fork.
#
# whatsappRust is a fork of ZapFast. This tool only ever:
#   * fetches upstream into refs/upstream/tags/* and refs/remotes/upstream/*
#   * previews what integrating a ref would change
#   * prepares an isolated worktree on a sync/* branch for human review
#   * validates that worktree (cargo fmt/clippy/test when available)
#   * reports, and records the exact upstream commit once a human has
#     approved and merged it into develop themselves
# It never merges into main/develop, force-pushes, hard-resets a user
# branch, discards uncommitted work, or resolves conflicts for you.
#
# Usage: scripts/upstream-sync.sh <command> [args]
#   status              remotes, branches, recorded upstream commit, divergence
#   check               fetch upstream, verify its identity, report new commits
#   preview <ref>       diffstat + risk flags for merge-base..<ref>, no changes
#   prepare <ref>       isolated worktree + sync/* branch, merge attempted there
#   validate            run fmt/clippy/tests in the prepared worktree
#   report              write a markdown report of the prepared/recorded sync
#   record <commit>     record <commit> as the integrated upstream commit
#                       (run only after you merged it into develop yourself)
#   abort               remove the prepared worktree/branch created by prepare
#
# Environment overrides (used by tests with temporary repositories):
#   UPSTREAM_SYNC_UPSTREAM_URL   expected upstream URL (default: crmne/zapfast)
#   UPSTREAM_SYNC_UPSTREAM_NAME  remote name (default: upstream)
#   UPSTREAM_SYNC_FORK_URL       expected fork URL (default: any, checked loosely)
#
# Exit codes: 0 ok, 2 usage, 3 identity/config error, 4 dirty tree,
#             5 conflicts/unmerged, 6 validation failed, 7 nothing prepared

set -euo pipefail

UPSTREAM_NAME="${UPSTREAM_SYNC_UPSTREAM_NAME:-upstream}"
EXPECTED_UPSTREAM_URL="${UPSTREAM_SYNC_UPSTREAM_URL:-https://github.com/crmne/zapfast.git}"
FORK_URL="${UPSTREAM_SYNC_FORK_URL:-}"
WORKTREE_ROOT=".worktrees"

die() { echo "upstream-sync: $*" >&2; exit "${EXIT_CODE:-1}"; }
usage() { sed -n '2,33p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }
need_repo() { git rev-parse --git-dir >/dev/null 2>&1 || { EXIT_CODE=3 die "not inside a git repository"; }; }

state_file() { echo "$(git rev-parse --git-dir)/upstream-sync.state"; }
state_get() { grep "^$1=" "$(state_file)" 2>/dev/null | head -1 | cut -d= -f2- || true; }
state_set() {
  local f; f="$(state_file)"; touch "$f"
  grep -v "^$1=" "$f" > "$f.tmp" 2>/dev/null || true
  printf '%s=%s\n' "$1" "$2" >> "$f.tmp"; mv "$f.tmp" "$f"
}
state_del() { local f; f="$(state_file)"; [ -f "$f" ] && grep -v "^$1=" "$f" > "$f.tmp" && mv "$f.tmp" "$f" || true; }

current_branch() { git symbolic-ref --short -q HEAD || echo "(detached)"; }

guard_clean() {
  if [ -n "$(git status --porcelain)" ]; then
    EXIT_CODE=4 die "working tree has uncommitted changes; commit or stash them first (nothing was discarded)"
  fi
}

check_identity() {
  need_repo
  local url
  url="$(git remote get-url "$UPSTREAM_NAME" 2>/dev/null || true)"
  [ -n "$url" ] || { EXIT_CODE=3 die "remote '$UPSTREAM_NAME' is missing; add it read-only (see UPSTREAM.md)"; }
  case "$url" in
    "$EXPECTED_UPSTREAM_URL"|"${EXPECTED_UPSTREAM_URL%.git}"|"${EXPECTED_UPSTREAM_URL%.git}/")
      ;;
    *)
      EXIT_CODE=3 die "'$UPSTREAM_NAME' is $url, expected $EXPECTED_UPSTREAM_URL - refusing to trust it"
      ;;
  esac
  if [ -n "$FORK_URL" ]; then
    local ourl; ourl="$(git remote get-url origin 2>/dev/null || true)"
    case "$ourl" in "$FORK_URL"|"${FORK_URL%.git}") ;; *) EXIT_CODE=3 die "origin is $ourl, expected $FORK_URL";; esac
  fi
  # The upstream remote must be push-proof.
  local pushurl; pushurl="$(git remote get-url --push "$UPSTREAM_NAME" 2>/dev/null || true)"
  case "$pushurl" in
    no_push|"$EXPECTED_UPSTREAM_URL"|"${EXPECTED_UPSTREAM_URL%.git}")
      if [ "$pushurl" != "no_push" ]; then
        echo "warning: '$UPSTREAM_NAME' push URL is not 'no_push'; set: git remote set-url --push $UPSTREAM_NAME no_push" >&2
      fi ;;
    *) EXIT_CODE=3 die "'$UPSTREAM_NAME' push URL is unexpected: $pushurl";;
  esac
}

fetch_upstream() {
  git fetch --prune --no-tags "$UPSTREAM_NAME" '+refs/heads/*:refs/remotes/'"$UPSTREAM_NAME"'/*'
  git fetch --prune --no-tags "$UPSTREAM_NAME" '+refs/tags/*:refs/upstream/tags/*'
}

resolve_ref() {
  local ref="$1" out=""
  # Prefer the namespaced upstream tag, then the plain ref.
  if git rev-parse -q --verify "refs/upstream/tags/$ref^{commit}" >/dev/null; then out="refs/upstream/tags/$ref"
  elif git rev-parse -q --verify "$ref^{commit}" >/dev/null; then out="$ref"
  else EXIT_CODE=3 die "cannot resolve ref '$ref' (fetch first with: $0 check)"; fi
  git rev-parse "$out^{commit}"
}

risk_flags() {
  # Echo risk notes for paths changed between merge-base and <commit>.
  local base="$1" head="$2" paths; paths="$(git diff --name-only "$base..$head")"
  echo "$paths" | grep -Eq '(^|/)(Cargo\.toml|Cargo\.lock)$' && echo "RISK dependencies: Cargo.toml/Cargo.lock changed - review pinned forks and policy in AGENTS.md"
  echo "$paths" | grep -Eq 'archive|encryption|keyring|credential' && echo "RISK auth/encryption/storage: archive, encryption or keyring code changed - review schema and key handling"
  echo "$paths" | grep -Eq 'src/archive\.rs|SCHEMA|MIGRATION' && echo "RISK database schema: archive schema/migrations may have changed"
  echo "$paths" | grep -Eq 'src/(backend|app|ui|paths|settings)/|src/(backend|app|ui|paths|settings)\.rs' && echo "NOTE integration: app/backend/UI/settings code changed - expect branding conflicts"
  echo "$paths" | grep -Eq '\.github/workflows|packaging/|\.github/' && echo "RISK publishing: workflows or packaging changed - do not let upstream release automation run on this fork"
  echo "$paths" | grep -Eq 'assets/sounds|LICENSE|THIRD-PARTY' && echo "RISK licensing: license/asset files changed - audit notices before keeping them"
  return 0
}

cmd_status() {
  need_repo
  echo "branch:            $(current_branch)"
  echo "HEAD:              $(git rev-parse --short HEAD) $(git log -1 --format=%s)"
  echo "origin:            $(git remote get-url origin 2>/dev/null || echo none)"
  echo "$UPSTREAM_NAME:           $(git remote get-url "$UPSTREAM_NAME" 2>/dev/null || echo none) (push: $(git remote get-url --push "$UPSTREAM_NAME" 2>/dev/null || echo '?'))"
  local recorded; recorded="$(state_get integrated_upstream)"
  echo "integrated upstream: ${recorded:-none recorded}"
  if git rev-parse -q --verify "refs/remotes/$UPSTREAM_NAME/main" >/dev/null; then
    local base; base="$(git merge-base HEAD "refs/remotes/$UPSTREAM_NAME/main")"
    echo "merge-base with $UPSTREAM_NAME/main: $(git rev-parse --short "$base")"
    echo "ahead/behind vs $UPSTREAM_NAME/main: $(git rev-list --left-right --count HEAD..."refs/remotes/$UPSTREAM_NAME/main" | tr '\t' ' ')(ahead behind)"
  fi
  echo "upstream tags (namespaced): $(git for-each-ref --format='%(refname)' refs/upstream/tags | wc -l | tr -d ' ')"
  echo "plain tags in refs/tags (fork must not publish upstream tags): $(git for-each-ref refs/tags | wc -l | tr -d ' ')"
  [ -z "$(git status --porcelain)" ] || echo "working tree:      dirty"
}

cmd_check() {
  check_identity
  guard_clean
  fetch_upstream
  local recorded target new
  recorded="$(state_get integrated_upstream)"
  target="refs/remotes/$UPSTREAM_NAME/main"
  git rev-parse -q --verify "$target" >/dev/null || { EXIT_CODE=3 die "no $target after fetch"; }
  echo "upstream identity: OK ($EXPECTED_UPSTREAM_URL)"
  echo "upstream/main:     $(git rev-parse --short "$target") $(git log -1 --format=%s "$target")"
  if [ -n "$recorded" ]; then
    new="$(git rev-list --count "$recorded..$target" 2>/dev/null || echo '?')"
    echo "integrated:        $(git rev-parse --short "$recorded" 2>/dev/null || echo "$recorded")"
    echo "new upstream commits since integrated: $new"
    [ "$new" != "0" ] && git log --oneline "$recorded..$target" | head -30
  else
    echo "integrated:        none recorded - run: $0 record <commit> after a reviewed merge"
  fi
  local risks; risks="$(risk_flags "$(git merge-base HEAD "$target")" "$target")"
  [ -n "$risks" ] && { echo "--- risk flags vs merge-base ---"; echo "$risks"; }
  return 0
}

cmd_preview() {
  check_identity
  [ $# -eq 1 ] || { EXIT_CODE=2 die "usage: $0 preview <ref>"; }
  local commit base; commit="$(resolve_ref "$1")"; base="$(git merge-base HEAD "$commit")"
  echo "ref:        $1"
  echo "commit:     $(git rev-parse "$commit")"
  echo "merge-base: $(git rev-parse --short "$base") ($(git log -1 --format=%s "$base"))"
  echo "commits:    $(git rev-list --count "$base..$commit") ahead of merge-base"
  git log --oneline "$base..$commit" | head -40
  echo "--- diffstat ---"; git diff --stat "$base..$commit" | tail -20
  local risks; risks="$(risk_flags "$base" "$commit")"; [ -n "$risks" ] && { echo "--- risk flags ---"; echo "$risks"; }
  echo "(preview only: nothing was fetched into your branches, merged, or modified)"
}

cmd_prepare() {
  check_identity; guard_clean
  [ $# -eq 1 ] || { EXIT_CODE=2 die "usage: $0 prepare <ref>"; }
  [ -z "$(state_get prepared_worktree)" ] || { EXIT_CODE=7 die "a sync is already prepared ($(state_get prepared_worktree)); validate/report it or run: $0 abort"; }
  fetch_upstream
  local commit short branch wt
  commit="$(resolve_ref "$1")"; short="$(git rev-parse --short "$commit")"
  branch="sync/upstream-$short"
  wt="$WORKTREE_ROOT/upstream-$short"
  git show-ref -q "refs/heads/$branch" && { EXIT_CODE=7 die "branch $branch already exists (remove it or abort first)"; }
  [ ! -e "$wt" ] || { EXIT_CODE=7 die "$wt already exists"; }
  mkdir -p "$WORKTREE_ROOT"
  git worktree add -b "$branch" "$wt" develop >/dev/null
  state_set prepared_worktree "$wt"; state_set prepared_branch "$branch"; state_set prepared_target "$commit"
  echo "prepared: worktree $wt on branch $branch (from develop)"
  echo "target:   $commit"
  if git -C "$wt" merge --no-ff --no-edit "$commit" >/dev/null 2>&1; then
    echo "merge:    clean. Review with: git -C $wt diff HEAD^..HEAD"
    echo "next:     $0 validate   (then report, review, and merge into develop yourself)"
  else
    echo "merge:    CONFLICTS in the isolated worktree - nothing was resolved for you." >&2
    git -C "$wt" status --short >&2
    echo "resolve in $wt, or run: $0 abort" >&2
    EXIT_CODE=5; return 0
  fi
}

cmd_validate() {
  local wt; wt="$(state_get prepared_worktree)"
  [ -n "$wt" ] && [ -d "$wt" ] || { EXIT_CODE=7 die "nothing prepared; run prepare first"; }
  cd "$wt"
  if [ -n "$(git status --porcelain)" ] && git diff --name-only --diff-filter=U | grep -q .; then
    EXIT_CODE=5 die "unresolved conflicts remain in $wt"
  fi
  command -v cargo >/dev/null || { EXIT_CODE=6 die "cargo not found; validation skipped is NOT a pass"; }
  echo "== cargo fmt --all --check =="; cargo fmt --all --check || { EXIT_CODE=6 die "fmt failed"; }
  echo "== cargo clippy =="; cargo clippy --locked --all-targets -- -D warnings || { EXIT_CODE=6 die "clippy failed"; }
  echo "== cargo test =="; cargo test --locked --all-targets || { EXIT_CODE=6 die "tests failed"; }
  state_set validated yes
  echo "validation: PASS"
}

cmd_report() {
  local wt branch target out
  wt="$(state_get prepared_worktree)"; branch="$(state_get prepared_branch)"; target="$(state_get prepared_target)"
  out="${1:-upstream-sync-report.md}"
  {
    echo "# Upstream sync report ($(date -Iseconds))"
    echo; echo "- integrated upstream commit: $(state_get integrated_upstream || echo none)"
    echo "- prepared target: ${target:-none} (branch: ${branch:-none}, worktree: ${wt:-none})"
    echo "- validated: $(state_get validated || echo not run)"
    echo "- prepared from: develop at $(git rev-parse --short develop 2>/dev/null || echo '?')"
    if [ -n "$target" ]; then
      echo; echo "## Risk flags"; risk_flags "$(git merge-base develop "$target")" "$target"
      echo; echo "## Commits"; git log --oneline "$(git merge-base develop "$target")..$target" | head -50
    fi
    echo; echo "No merge into main/develop was performed by this tool."
  } > "$out"
  echo "report written: $out"
}

cmd_record() {
  check_identity
  [ $# -eq 1 ] || { EXIT_CODE=2 die "usage: $0 record <commit>"; }
  local commit; commit="$(resolve_ref "$1")"
  cat <<EOF
About to record $commit as the integrated upstream commit.
Only do this after a human reviewed the sync/ branch and merged it into
develop. Type 'yes' to confirm:
EOF
  read -r reply || true
  [ "$reply" = yes ] || { echo "not recorded"; return 0; }
  state_set integrated_upstream "$commit"
  echo "recorded integrated upstream: $commit"
}

cmd_abort() {
  local wt branch; wt="$(state_get prepared_worktree)"; branch="$(state_get prepared_branch)"
  [ -n "$wt" ] || { EXIT_CODE=7 die "nothing prepared"; }
  [ -d "$wt" ] && git worktree remove --force "$wt" || true
  [ -n "$branch" ] && git branch -D "$branch" >/dev/null 2>&1 || true
  state_del prepared_worktree; state_del prepared_branch; state_del prepared_target; state_del validated
  echo "aborted: removed $wt and branch $branch (develop/main untouched)"
}

main() {
  local cmd="${1:-}"; shift || true
  case "$cmd" in
    status) cmd_status "$@" ;;
    check) cmd_check "$@" ;;
    preview) cmd_preview "$@" ;;
    prepare) cmd_prepare "$@" ;;
    validate) cmd_validate "$@" ;;
    report) cmd_report "$@" ;;
    record) cmd_record "$@" ;;
    abort) cmd_abort "$@" ;;
    -h|--help|help|"") usage; [ -n "$cmd" ] && [ "$cmd" != help ] && exit 2 || exit 0 ;;
    *) echo "unknown command: $cmd" >&2; usage >&2; exit 2 ;;
  esac
}
main "$@"
