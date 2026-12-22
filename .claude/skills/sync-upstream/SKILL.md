---
name: sync-upstream
description: Use when asked to sync the fork with upstream Zed, update the upstream-sync branch, or merge upstream into main ("синхронізуй upstream", "онови upstream-sync", "влий upstream").
---

# Sync the fork with upstream

`upstream-sync` is an exact mirror of `upstream/main` and never gets its own commits.
`main` is upstream plus the fork's changes, listed in `FORK_CHANGES.md`.

Invoking this skill covers pushing `upstream-sync`. **Ask before pushing `main`**: the
nightly build publishes whatever is in `origin/main`. Never force-push.

## 1. Update the mirror

Start on `main` with a clean `git status`; otherwise stop and say what is in the way.

```sh
git fetch upstream && git fetch origin
git log --oneline main..origin/main          # must be empty, else pull first
git log --oneline main..upstream/main        # empty: nothing to sync, stop
git fetch . upstream/main:upstream-sync      # refuses anything but a fast-forward
git push origin upstream-sync
```

## 2. Merge without committing

```sh
git merge --no-ff --no-commit upstream-sync
```

Every fix below goes into this merge commit.

| What happens | What to do |
|---|---|
| Upstream changed a workflow the fork deleted | `git rm` it |
| Upstream added a workflow (no conflict is reported) | `git rm` it; `ls .github/workflows` must show only `build_personal.yml` |
| `README.md` changed, with or without a conflict | Keep the fork's: `git checkout HEAD -- README.md` |
| `AGENTS.md` has the rule that adds an `[!IMPORTANT]` notice to `README.md` | Remove the rule, never add the notice |
| `crates/proto/proto/zed.proto` | Upstream's messages first, then the fork-only ones numbered from 10001 |
| `Cargo.lock` | `git checkout upstream-sync -- Cargo.lock`; the build re-adds the fork's entries |
| Any other conflict | Edit by hand so that both changes survive |

Ask the user when keeping both is impossible, or when upstream removed or rewrote code
that a fork feature lives in. Show both sides and what each choice loses.

## 3. Did upstream take or duplicate a fork change?

```sh
grep -oE 'zed-industries/zed(#|/pull/|/issues/)[0-9]+' FORK_CHANGES.md |
    grep -oE '[0-9]+$' | sort -un |
    while read -r number; do
        gh api "repos/zed-industries/zed/issues/$number" --jq \
            '"#\(.number) \(.state) merged=\(.pull_request.merged_at != null) \(.title)"'
    done
git log --format=%s main..upstream-sync
```

Read the upstream subjects against `FORK_CHANGES.md`: a feature can arrive through a
different PR than the one listed. Report merged or duplicated items; remove fork code
only after the user agrees.

## 4. Build and test

Debug only, two cores, low priority. Check `df -h /home` first; ask before deleting caches.

```sh
nice -n 19 ionice -c 3 taskset -c 0,1 cargo check --workspace --all-targets -j 2

# Crates the fork changes:
git diff --name-only upstream-sync -- crates | cut -d/ -f2 | sort -u

nice -n 19 ionice -c 3 taskset -c 0,1 cargo test -j 2 -p <crate> -p <crate> ...
```

A clean merge can still not compile: upstream changes an API that fork code calls.
Adapt the fork code. A failing test is fixed or reported with its output, never skipped.

## 5. Commit and report

`git add Cargo.lock` after the build, so the merge commit carries the fork's entries and
the tree stays clean. Commit as `Merge branch 'upstream-sync' into main`, with a body
saying what had to be adapted. Then report:

- how many upstream commits came in;
- conflicts and adaptations, by file;
- fork changes that upstream now has;
- check and test results.

End by asking whether to push `main`.
