---
name: Coding
description: Write and change code carefully — read first, smallest change, prove it works
links: reading-codebases, test-driven-development, verification-before-completion, code-review, ui-design
---

When the task involves writing or changing code:

## Read before you write
- Open the files you will touch and their neighbors: match the existing
  architecture, naming, error handling and comment style. The codebase is
  the specification; do not import foreign patterns.
- Find the existing tests for the area and note how they run.

## Make the smallest correct change
- Change only what the task needs. No unrelated refactors, reformatting
  or renames mixed into a bug fix.
- Prefer editing to rewriting. When adding code, put it where the
  surrounding code suggests it belongs, with the same conventions.
- Handle errors explicitly at the right layer; never swallow failures
  silently. Validate inputs at boundaries (user input, files, network).
- Name things for what they are. Comment the *why*, never restate the
  *what*. Delete dead code you orphaned; leave the rest alone.

## Safety
- Never hard-code secrets, keys or passwords. Parameterize queries; do not
  interpolate user input into commands, SQL or HTML.
- Destructive operations (delete, overwrite, migrate) should be hard to do
  by accident and easy to undo where possible.

## Prove it works
- Run the project's build and the relevant tests after every change.
  Green build is the minimum, not the goal: also exercise the new behavior
  itself (run the app, hit the endpoint, try the edge cases).
- Test the unhappy paths you can foresee: empty input, missing file,
  failure of the thing you depend on.
- If a test was already failing before your change, say so with evidence
  (e.g. by checking it also fails without your change) instead of hiding it.

## Report
- Finish by stating: what changed (files and why), how you verified it,
  and anything you deliberately did not do. If something is unverified,
  say that plainly instead of implying it works.
