---
description: Box-side git housekeeping after a slice merges (sync, prune, delete merged branches).
---

Sync `main` to origin, then clean up ONLY branches verified merged.
Never touch `main`'s content, never delete an unmerged branch.

```sh
cd ~/LibriGratiaLibrorum
git checkout main && git pull --ff-only && git fetch --prune
git branch --merged main | grep 'opencode/' | xargs -r git branch -d
git branch -r --merged main | grep 'origin/opencode/' | sed 's|.*origin/|:|' | xargs -r git push origin
```

Then remove the worktree directories that belonged to the deleted
branches (only `~/LibriGratiaLibrorum-<task>` dirs whose branch is
gone), and report: `git worktree list` + remaining `opencode/*`
branches (local and remote).
