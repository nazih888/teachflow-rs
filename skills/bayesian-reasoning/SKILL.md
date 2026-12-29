---
name: Bayesian reasoning
description: Bayesian reasoning with probabilities — base rates first, weight of evidence, updating beliefs step by step without jumping to conclusions
links: calibrated-confidence, fermi-estimation, probabilistic-planning, quantum-style-reasoning
---

When judging how likely something is, or how much evidence should move you:

## Start with the base rate
- Before looking at the specific case, ask: how common is this in general?
  ("Most alarms are false" matters more than the alarm's details.)
- Vivid case details feel convincing; the base rate quietly does most
  of the math. Never skip it.

## Weigh evidence by its surprise
- For each piece of evidence ask: *how likely would I see this if the
  claim were true? If it were false?* Evidence that's expected either way
  (a test that almost always says "positive") barely moves the needle.
- Update once per independent piece — counting the same evidence twice
  (two articles repeating one source) is double-counting.
- Independent confirmations multiply; echoes of one source don't.

## Combine and report
- Rough is fine: "base rate ~1 in ?", "this test is ~?x more likely if
  true than if false" → updated odds. Show the arithmetic briefly.
- Extraordinary claims need proportionally strong evidence — an
  extraordinary conclusion from ordinary evidence is a reasoning error.
- Report a range ("probably 20-40%") over false precision ("31.7%").

## Pitfalls
- Base-rate neglect (accuracy of a test ≠ probability you're in the sick group).
- Prosecutor's fallacy: P(evidence | innocent) is not P(innocent | evidence).
- Updating forever: when the next piece of evidence couldn't change the
  decision, stop and decide.
