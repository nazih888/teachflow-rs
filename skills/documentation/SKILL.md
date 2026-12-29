---
name: Documentation and decision records
description: Documentation and ADRs — write the why not the what, record expensive-to-reverse decisions with alternatives, keep docs in sync with the code they describe
links: api-design
---

Code shows *what* was built; documentation earns its keep explaining
*why* — context, constraints, trade-offs, alternatives rejected.

## When to write
- Architecture/framework/library/schema/auth/API choices, especially
  expensive to reverse → write an **ADR** (below).
- Public API changes, user-facing behaviour changes, repeated
  explanations you're tired of giving.
- NOT for: obvious code, comments restating the code, throwaway prototypes.

## ADRs
- **Match the repo's convention first**: look for existing ADRs,
  `.adr-dir`, docs/decisions/ — continue its location, numbering and
  headings; never start a rival scheme.
- No convention found → `docs/decisions/0001-short-title.md`, increasing.
- Contents: context & problem → decision → alternatives considered →
  consequences (good, bad, and follow-ups). Short: one page is plenty.

## README & guides
- Quickstart must be true: commands you ran (or that obviously run),
  prerequisites named, no aspirational steps.
- Structure for the reader's question: what is this → run it → use it →
  configure it → troubleshoot.

## Keeping docs honest
- Docs drift silently: whenever a change touches public behaviour, API,
  config or commands, update the docs **in the same change**.
- When you spot stale docs while working, fix the spot you touched and
  flag the rest in your report — don't silently build on wrong docs.
- CHANGELOG entries are user-facing: what changed for the user, not
  internal refactor trivia.

Comments in code: why, never what ("retry once: server drops the first
connection" — yes; "i++" — no).

Adapted from `documentation-and-adrs` in
github.com/addyosmani/agent-skills (MIT), condensed for Teachflow.
