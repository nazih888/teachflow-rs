---
name: Code review
description: Code review in both directions — review a diff for correctness security tests and clarity with ranked findings, and receive feedback by verifying before implementing it
links: verification-before-completion, git-workflow
---

## Giving a review (of a diff, branch or PR)
Review early — after a major feature and before merging. Judge the diff
in context: read the intent/requirements and surrounding code, not just
the changed lines.

Check, in severity order:
- **Critical** — correctness bugs, broken edge cases, security holes
  (injection, secrets, missing auth checks), data loss.
- **Important** — missing tests for new behaviour/failure paths,
  error handling swallowed, API/boundary contracts broken, scope creep
  unrelated to the task.
- **Minor** — naming, clarity, duplication, comment quality.

Report each finding as: severity + file:line + why it matters + concrete
fix. Also state what you verified as good. No vague "looks fine" —
either you checked it or you didn't review it.

## Receiving a review
- Read all feedback without reacting; restate each item in your own
  words; verify it against the actual codebase before implementing.
- If any item is unclear, **ask before implementing anything** — items
  are often related, and partial understanding becomes wrong code.
- Implement one item at a time, testing each.
- Push back with technical evidence (code/tests) when feedback is wrong
  for this codebase. No performative agreement ("You're absolutely
  right!") — actions and evidence over words.
- Acknowledge uncertainty honestly: "verified and fixed" vs "assumed".

Adapted from `requesting-code-review` and `receiving-code-review` in
github.com/obra/superpowers (MIT), condensed for Teachflow.
