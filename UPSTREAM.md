# whatsappRust upstream workflow

whatsappRust is a fork of [ZapFast](https://github.com/crmne/zapfast)
(MIT, © 2026 Carmine Paolino). This file is the safe procedure for tracking
upstream without disturbing the fork's independent identity or data.

## Remotes and branches

| Remote | URL | Push |
|---|---|---|
| `origin` | `https://github.com/chandan0000001/whatsappRust` | allowed |
| `upstream` | `https://github.com/crmne/zapfast.git` | `no_push` (read-only) |

Upstream tags live only under `refs/upstream/tags/*`; `refs/tags` stays
empty on this fork so no upstream release tag can trigger the original
release workflow. A local pre-push hook also blocks pushes to `upstream`
and tag pushes (see `docs/IDENTITY.md`).

Branches: `main` (stable, mirrors upstream releases), `develop`
(integration), `feature/*`, `fix/*`, `perf/*`, `sync/*`, `upstream-pr/*`.
Nothing merges into `main` automatically, ever.

## Fork base

- Base commit: `1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2`
  ("Pick audio and video devices in Settings and from the call's buttons (#1214)")
- Upstream release at base: `v0.22.1` (tag `978afece…`, commit `88786e7…`);
  base is 3 commits past that tag.

## The sync tool

```sh
scripts/upstream-sync.sh status    # remotes, divergence, recorded commit
scripts/upstream-sync.sh check     # fetch upstream, verify identity, list new commits + risk flags
scripts/upstream-sync.sh preview <ref>   # no-change diffstat/risk report for a tag or branch
scripts/upstream-sync.sh prepare <ref>   # isolated .worktrees/ worktree on sync/upstream-<sha>
scripts/upstream-sync.sh validate        # cargo fmt/clippy/test inside the worktree
scripts/upstream-sync.sh report          # markdown report (default upstream-sync-report.md)
scripts/upstream-sync.sh abort           # remove prepared worktree + sync branch
scripts/upstream-sync.sh record <commit> # after YOU merged into develop: record integrated commit
```

Guarantees: verifies the upstream URL before trusting it; refuses a dirty
tree; never merges into `main`/`develop`; never force-pushes, hard-resets
user branches, discards work, or resolves conflicts silently (conflicts
stop in the worktree for a human). Risk flags call out dependency,
auth/encryption/schema, integration, publishing and licensing changes.

Record the exact integrated upstream commit only after validation and
human approval (`record` asks for confirmation). The record lives in
`.git/upstream-sync.state`, not in the tree.

## Manual equivalent

```sh
git fetch upstream '+refs/heads/*:refs/remotes/upstream/*' '+refs/tags/*:refs/upstream/tags/*'
git log --oneline develop..upstream/main
git diff --stat $(git merge-base develop upstream/main)..upstream/main
git worktree add .worktrees/upstream-<sha> -b sync/upstream-<sha> develop
git -C .worktrees/upstream-<sha> merge upstream/main   # resolve by hand if needed
```

## Recovery

- Bad prepare: `scripts/upstream-sync.sh abort` (removes only the worktree
  and `sync/*` branch it created).
- Conflicted worktree: resolve in place, or `abort` and re-`prepare`.
- Wrongly recorded commit: edit `.git/upstream-sync.state` (or record the
  correct commit).
- Accidental upstream fetch into `refs/tags`: tags are namespaced via
  `git config remote.upstream.tagOpt --no-tags`; delete strays with
  `git tag -d <name>` (objects remain under `refs/upstream/tags/*`).
- Never: `git push upstream`, force-push, `git reset --hard` on user
  branches, or push upstream `v*` tags to the fork.

## Future upstream update workflow

Keep `upstream` pointed read-only (`push = no_push`) at `https://github.com/crmne/zapfast.git` and separate from `origin` (`https://github.com/chandan0000001/whatsappRust`).

1. **Fetch and inspect upstream releases**:
   ```sh
   scripts/upstream-sync.sh check
   git log --oneline integration/stable..upstream/main
   git diff --stat $(git merge-base integration/stable upstream/main)..upstream/main
   ```
   Also inspect upstream release tags (`refs/upstream/tags/*`) and `Cargo.lock` diffs for protocol (`whatsapp-rust`) or toolkit (`fastframe`, `egui`) updates before integrating.

2. **Create a temporary synchronization branch and worktree**:
   ```sh
   scripts/upstream-sync.sh prepare <tag-or-upstream/main>
   ```
   This creates an isolated `.worktrees/upstream-<sha>` worktree on `sync/upstream-<sha>` without touching `integration/stable`, `main`, or `develop`.

3. **Resolve conflicts while preserving fork-specific changes**:
   - Keep `src/identity.rs`, XDG/keyring isolation (`adopt_previous_names()` no-op), fork attribution, `UPDATES_ENABLED` policy, and packaging IDs intact.
   - Check whether upstream has incorporated any fixes previously carried in whatsappRust (for example active-call navigation, upload limits, or video attachment previews) and drop redundant fork hunks cleanly.
   - Keep `Cargo.toml` and `Cargo.lock` compliant with `.github/scripts/check-dependency-sources.py`.

4. **Validate before integrating**:
   ```sh
   scripts/upstream-sync.sh validate
   python3 .github/scripts/check-dependency-sources.py
   python3 .github/scripts/check-review-evidence.py
   cargo build --release --locked
   ```
   Review the diff (`scripts/upstream-sync.sh report`), merge the validated `sync/*` branch into your working integration branch, then record the integrated upstream commit:
   ```sh
   scripts/upstream-sync.sh record <upstream-commit>
   scripts/upstream-sync.sh abort   # removes only the temporary sync worktree/branch
   ```

5. **Contributing general improvements back upstream**:
   - Branch from `upstream/main` (`git checkout -b upstream-pr/<topic> upstream/main`) so contributions stay free of whatsappRust branding, identity changes, personal links, validation reports, and unverified experimental features.
   - Run full tests and `cargo fmt`/`clippy` on the `upstream-pr/*` branch, push to `origin` (`chandan0000001/whatsappRust`), and open a focused draft pull request against `crmne/zapfast` targeting one logical change at a time.

## Tests

`scripts/test-upstream-sync.sh` exercises status/check/preview/prepare/
report/abort against temporary local repositories only.
