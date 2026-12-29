---
name: Refactoring safely
description: Behavior-preserving improvement in small reversible steps — characterization tests first, one change at a time, verify after each step, never mix refactoring with features
links: test-driven-development, systematic-debugging, verification-before-completion, reading-codebases
---

Refactoring changes structure without changing behavior. Done wrong
it is just risk with better typography:

## Build the safety net first
- If tests exist, run them and watch them pass before touching
  anything (verification-before-completion skill).
- If they do not, write characterization tests pinning current
  observable behavior — including the quirks — before the refactor.

## One transformation at a time
- Rename, extract, move, simplify: one kind of change per step, in
  the smallest step that still compiles and passes.
- Commit or checkpoint after each verified step; a bad step should
  be undoable in seconds.

## Verify behavior equivalence
- After each step: tests green, and for user-facing behavior, one
  end-to-end check of the real flow.
- Diff review: the diff should show only the intended transformation;
  drive-by "improvements" are how refactors become rewrites.

## Hard rules
- Never mix refactoring with a feature or a fix in the same change —
  if a bug blocks the refactor, fix it separately and label it.
- Stop when the goal structure is reached; refactoring that never
  ends is rewriting, and rewriting needs its own justification.
- Performance is a behavior too: measure before/after if the change
  touches hot paths, especially on weak hardware.
