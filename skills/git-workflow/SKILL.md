---
name: Git workflow and versioning
description: Git workflow and versioning — atomic commits, check status and diff before committing, meaningful messages, and never destructive commands without explicit confirmation
links: verification-before-completion, code-review
---

Git is the safety net: commits are save points, history is documentation.
Every code change flows through it with discipline.

## Before any git action
- `git status` and current branch first. Know what is dirty, staged,
  untracked — never commit blind.
- Substantial work goes on a short-lived branch, not directly on main;
  keep branches short-lived (days) to limit merge pain.

## Commits: early, atomic, explained
- Commit each successful increment separately: implement → test →
  verify → commit → next slice. One logical change per commit.
- Review the staged diff before committing (`git diff --staged`):
  no stray files, no debug prints, no secrets/keys/generated junk.
- Message: short imperative subject saying *why* ("Reject empty titles
  so the list cannot render blank rows"), body when the why needs more.

## Never without explicit user confirmation
- `push --force`, `reset --hard`, `clean -fd[x]`, rewriting published
  history, deleting branches, committing secrets. These destroy work;
  the agent asks first, always.

## Conflicts and surprises
- Read both sides of every conflict marker; resolve the whole file,
  then run the tests. Don't "just take ours/theirs" blindly.
- If the tree contains changes you didn't make, stop and say so —
  never commit, stash or discard someone else's work silently.
- Detached HEAD, rebase-in-progress, lock files: name the state in
  your report before acting.

## Report
End state plainly: branch, commits made (hash + subject), what remains
uncommitted and why.

Adapted from `git-workflow-and-versioning` in
github.com/addyosmani/agent-skills (MIT), condensed for Teachflow.
