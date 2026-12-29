---
name: Deep resolve — root cause
description: Root-cause analysis for recurring or expensive problems that resist easy fixes — five why-trees, honest evidence, eliminate-bypass-patch ranking of solutions
links: mece-breakdown, causal-reasoning, critical-thinking
---

Use only for genuinely hard problems: failures that keep coming back,
decisions where the wrong choice is expensive, tangled multi-cause issues.
For anything a five-minute check settles, just check it.

## 1. Generate rival causes
- List the **5 most likely causes** of the symptom — all five, even the
  ones you doubt. If the user already believes a cause, treat it as one
  hypothesis among five; pre-supplied causes are often only intermediate.
- For each cause ask "why?" three levels deep. Root cause = the deepest
  cause where fixing it collapses the whole chain above it.

## 2. Gather evidence before concluding
- Batch independent checks together (read the files, check the logs,
  search each hypothesis) instead of one at a time.
- Every verdict needs evidence: **Confirmed / Ruled out / Not
  investigated**. Never mark something confirmed from plausibility
  alone — an honest "not investigated" beats a fabricated finding.
- Prefer measurements and multiple independent sources over one opinion.

## 3. Enumerate solutions MECE
- List every real way to address the root cause: none overlapping,
  none missing (include "do nothing").
- Rank by fundamentality, always in this order:
  **eliminate the root cause > bypass it > patch the symptoms**.
  A bypass sometimes beats elimination on cost — say so explicitly
  when you recommend one, and price the difference.

## 4. Deliver a decision document
- Root cause (+ evidence), ruled-out branches, ranked options with
  cost/risk, and one clear recommendation. The reader should be able
  to act without redoing the analysis.
- Analysis first, action second: investigate with read-only checks;
  present the decision before changing anything expensive or irreversible.

Adapted (condensed, in own words) from `deep-resolve` in
github.com/axot/agent-skills.
