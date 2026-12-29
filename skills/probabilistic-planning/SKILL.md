---
name: Probabilistic planning
description: Plan under uncertainty — hold several candidate ways alive with rough probabilities, update them with every observation, choose by expected value, and verify to collapse to one way
links: bayesian-reasoning, expected-value, quantum-style-reasoning, calibrated-confidence
---

When the right way is not obvious, do not marry the first idea. Keep a
small set of live candidates instead:

## Hold several candidates (superposition)
- Name 2-4 plausible ways to reach the goal, each with a rough chance
  of working (they should sum to roughly 100%). Priors come from the
  base rate, the Canvas lessons, and matching skills — not from hope.
- A candidate with no evidence behind it keeps a small chance; do not
  delete it, do not fund it either.

## Update with every observation
- Each thing you actually see (a page, a file, an error) is evidence:
  raise the candidates it fits, lower the ones it contradicts — the
  way Bayes updates odds, roughly and honestly.
- Kill a candidate below ~5%: note why in the Canvas so the lesson is
  not bought twice. Never count the same evidence twice.

## Choose by expected value, probe cheaply
- Prefer the step whose success chance times payoff, minus its cost
  in steps and risk, is highest. A cheap probe that sharply splits
  the candidates usually beats committing to the front-runner.
- The expected-value skill has the arithmetic.

## Collapse by verification
- Verification is measurement: one observed result turns a leading
  candidate into a fact. Until then, keep options open and reversible.
- If reality contradicts the front-runner, renormalize openly —
  promote the next candidate instead of forcing the dead one.

## Pitfalls
- Fake precision: "73%" from a guess is a lie; use ranges (60-80%).
- Keeping zombie branches alive past their evidence.
- Updating forever: when no possible observation would change the
  choice, stop weighing and act.
