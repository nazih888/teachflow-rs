---
name: Abductive reasoning
description: Inference to the best explanation — generate several explanations for a surprising fact, rank them by coverage, simplicity and base rate, derive predictions that tell them apart, and test the cheapest discriminator first
links: bayesian-reasoning, causal-reasoning, probabilistic-planning, first-principles
---

Something unexpected happened (a bug, a strange result, a behavior
that should not occur). Abduction turns it into progress:

## Generate before judging
- Write down at least three explanations that would produce exactly
  this observation — including boring ones (typo, stale cache, wrong
  file, race) before clever ones.
- One explanation is a guess; three is a search space.

## Rank by three measures
- Coverage: does it explain *all* the symptoms, including the odd
  ones, not just the headline?
- Simplicity: fewer new entities/assumptions is better.
- Base rate: how often does this cause happen in this codebase/site
  in general? (bayesian-reasoning skill: priors first.)

## Derive discriminating predictions
- For the top two explanations, ask: "if this were true, what else
  would I necessarily see — that the other explanation says I won't?"
- That difference is your test. Run the cheapest discriminating
  check first (expected-value skill: probe by information gain).
- A prediction nobody checked is decoration; a checked
  discriminator is evidence.

## Close the loop
- When one explanation survives, say what would have proven it
  wrong — and record the cause in the Canvas so the same mystery is
  never paid for twice.

Pitfalls: single-cause tunnel vision; explaining the symptom you
noticed and ignoring the adjacent anomaly; falling in love with the
first clever explanation.
